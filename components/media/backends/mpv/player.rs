/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::{Cell, OnceCell};
use std::ops::{Deref, Range};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use log::warn;
use malloc_size_of_derive::MallocSizeOf;
use servo_base::generic_channel::{self, GenericCallback, GenericReceiver, TryReceiveError};
use servo_media::MediaInstanceError;
use servo_media_player::video::VideoFrameRenderer;
use servo_media_player::{PlaybackState, Player, PlayerError, PlayerEvent, SeekLock, SeekLockMsg};
use servo_media_streams::registry::MediaStreamId;
use servo_media_traits::{ClientContextId, MediaInstance};

use crate::Instances;
use crate::events::EventThread;
use crate::handle::{MpvError, MpvHandle, Node};
use crate::render::{RenderThread, VideoSize};
use crate::stream::{BridgeObserver, SeekReply, StreamBridge};

const DEFAULT_PAUSED: bool = true;
const DEFAULT_MUTED: bool = false;
const DEFAULT_VOLUME: f64 = 1.0;
const DEFAULT_PLAYBACK_RATE: f64 = 1.0;

/// How often a seek waiting for Servo checks whether the player is gone.
const SEEK_ANSWER_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// A media player backed by libmpv.
///
/// Its libmpv instance is only created when first needed, usually when Servo pushes the
/// first bytes of the media, so a media element that never loads costs no mpv threads.
/// Operations that are not wired to libmpv yet report a `PlayerError::Backend` instead of
/// silently succeeding.
#[derive(MallocSizeOf)]
pub struct MpvPlayer {
    id: usize,
    context_id: ClientContextId,
    /// The backend's instance table. Weak so a player never keeps its backend alive.
    #[ignore_malloc_size_of = "Owned by the backend"]
    instances: Weak<Mutex<Instances>>,
    /// Options of the libmpv instance, read when it gets created.
    #[ignore_malloc_size_of = "Shared by every player, and only static strings"]
    options: Arc<[(&'static str, &'static str)]>,
    /// Where the events of the libmpv instance go, once it exists.
    #[ignore_malloc_size_of = "Owned by Servo"]
    sender: GenericCallback<PlayerEvent>,
    /// Where Servo pushes the media, read by libmpv as `aether-media://<id>`.
    #[ignore_malloc_size_of = "The stream bridge does not report its queued bytes yet"]
    bridge: Arc<StreamBridge>,
    /// Whether libmpv was asked to load the media from the bridge.
    loading: Cell<bool>,
    /// Whether Servo can fetch the media from any offset, so that it can be seeked.
    seekable: Cell<bool>,
    #[ignore_malloc_size_of = "libmpv allocates outside of the Rust heap"]
    handle: OnceCell<Instance>,
    /// Whether this player was playing when its page got suspended, so `resume` restarts
    /// it. A media paused by the page stays paused when the page is resumed.
    resume_after_suspend: Cell<bool>,
    /// The requested mute state, applied to libmpv once its instance exists.
    muted: Cell<bool>,
    /// The requested HTML volume, applied to libmpv once its instance exists.
    volume: Cell<f64>,
    /// The requested playback rate, applied to libmpv once its instance exists.
    playback_rate: Cell<f64>,
    /// Whether libmpv is paused only because the playback rate is 0, while the media
    /// element plays. Shared with the event thread, which hides that pause from Servo.
    #[ignore_malloc_size_of = "A flag shared with the event thread"]
    paused_for_zero_rate: Arc<AtomicBool>,
    /// Where the frames go: only `<video>` elements have one, and only they decode video.
    #[ignore_malloc_size_of = "Owned by Servo"]
    video_renderer: Option<Weak<Mutex<dyn VideoFrameRenderer>>>,
}

impl MpvPlayer {
    pub(crate) fn new(
        id: usize,
        context_id: ClientContextId,
        instances: Weak<Mutex<Instances>>,
        options: Arc<[(&'static str, &'static str)]>,
        sender: GenericCallback<PlayerEvent>,
        video_renderer: Option<Weak<Mutex<dyn VideoFrameRenderer>>>,
    ) -> MpvPlayer {
        // Servo keeps what it fetches until the player asks for it with `NeedData` (its
        // `BufferedDataSource` starts locked), as GStreamer's appsrc does when it starts.
        // Servo starts its fetch right after creating the player, in the same task: this
        // event reaches it once the fetch exists.
        let _ = sender.send(PlayerEvent::NeedData);
        MpvPlayer {
            id,
            context_id,
            instances,
            options,
            bridge: Arc::new(StreamBridge::new(Box::new(Notifier::new(sender.clone())))),
            sender,
            loading: Cell::new(false),
            seekable: Cell::new(false),
            handle: OnceCell::new(),
            resume_after_suspend: Cell::new(false),
            muted: Cell::new(DEFAULT_MUTED),
            volume: Cell::new(DEFAULT_VOLUME),
            playback_rate: Cell::new(DEFAULT_PLAYBACK_RATE),
            paused_for_zero_rate: Arc::new(AtomicBool::new(false)),
            video_renderer,
        }
    }

    /// The libmpv instance of this player, created on first use.
    fn handle(&self) -> Result<&MpvHandle, PlayerError> {
        if let Some(handle) = self.handle.get() {
            return Ok(handle);
        }
        let mut options = self.options.to_vec();
        if self.video_renderer.is_some() {
            // Overrides `vid=no`: libmpv applies the options in order.
            options.push(("vid", "auto"));
        }
        let handle = Arc::new(MpvHandle::new(&options).map_err(backend_error)?);
        if self.muted.get() != DEFAULT_MUTED {
            handle
                .set_flag("mute", self.muted.get())
                .map_err(backend_error)?;
        }
        if self.volume.get() != DEFAULT_VOLUME {
            handle
                .set_double("volume", html_to_mpv_volume(self.volume.get()))
                .map_err(backend_error)?;
        }
        // A rate of 0 needs no speed: libmpv starts paused, and `play` keeps it paused.
        if self.playback_rate.get() != DEFAULT_PLAYBACK_RATE && self.playback_rate.get() > 0.0 {
            handle
                .set_double(
                    "speed",
                    playback_rate_to_mpv_speed(self.playback_rate.get()),
                )
                .map_err(backend_error)?;
        }
        handle
            .add_stream_protocol(self.bridge.clone())
            .map_err(backend_error)?;
        // The event thread publishes the size of the video, which the render thread renders
        // at. Only `<video>` elements get a renderer. Its render context must exist before
        // the media is loaded, which happens on the first `push_data`.
        let video_size = Arc::new(VideoSize::default());
        let render = match &self.video_renderer {
            Some(renderer) => Some(
                RenderThread::spawn(
                    handle.clone(),
                    video_size.clone(),
                    renderer.clone(),
                    self.sender.clone(),
                )
                .map_err(backend_error)?,
            ),
            None => None,
        };
        // Wakes the render thread up when the size changes, so that it renders the current
        // frame again at the new size.
        let wake_renderer: Box<dyn Fn() + Send> = match &render {
            Some(render) => Box::new(render.waker()),
            None => Box::new(|| {}),
        };
        let events = EventThread::spawn(
            &handle,
            self.sender.clone(),
            self.paused_for_zero_rate.clone(),
            video_size,
            wake_renderer,
        )
        .map_err(backend_error)?;
        Ok(self.handle.get_or_init(|| Instance {
            _render: render,
            _events: events,
            handle,
        }))
    }

    /// Ends the pause of a zero playback rate, when the media element pauses. libmpv is
    /// already paused, so it reports no change: tell Servo.
    fn end_zero_rate_pause(&self) {
        if self.paused_for_zero_rate.swap(false, Ordering::AcqRel) {
            let _ = self
                .sender
                .send(PlayerEvent::StateChanged(PlaybackState::Paused));
        }
    }
}

/// Turns the requests of the bridge into `PlayerEvent`s for Servo.
struct Notifier {
    sender: GenericCallback<PlayerEvent>,
    /// Sent to Servo with each `SeekData`, to answer it.
    seek_lock: SeekLock,
    /// Servo's answers to seeks. One channel for the whole life of the player, like the
    /// GStreamer backend's `SeekChannel`: `SeekLock::unlock` panics if it is gone.
    seek_answers: Mutex<GenericReceiver<SeekLockMsg>>,
}

impl Notifier {
    fn new(sender: GenericCallback<PlayerEvent>) -> Notifier {
        let (lock_channel, seek_answers) =
            generic_channel::channel().expect("Couldn't create IPC channel");
        Notifier {
            sender,
            seek_lock: SeekLock { lock_channel },
            seek_answers: Mutex::new(seek_answers),
        }
    }
}

impl BridgeObserver for Notifier {
    fn need_data(&self) {
        // Fails only once the media element is gone, which drops this player soon.
        let _ = self.sender.send(PlayerEvent::NeedData);
    }

    fn enough_data(&self) {
        let _ = self.sender.send(PlayerEvent::EnoughData);
    }

    fn seek_data(&self, offset: u64, bridge: &StreamBridge) -> SeekReply {
        let refused = || SeekReply {
            data_will_come: false,
            ack: Box::new(|| {}),
        };
        // libmpv seeks a stream from a single demuxer thread: there is one seek at a time.
        let answers = self.seek_answers.lock().unwrap();
        if self
            .sender
            .send(PlayerEvent::SeekData(offset, self.seek_lock.clone()))
            .is_err()
        {
            return refused();
        }
        // Servo answers once it fetches from `offset`, but drops the request if the media
        // element changed source meanwhile. Wait in slices, so that cancelling the bridge,
        // which the player does when it goes away, frees libmpv's demuxer thread.
        loop {
            match answers.try_recv_timeout(SEEK_ANSWER_POLL_INTERVAL) {
                Ok((data_will_come, ack)) => {
                    // The bridge then fails libmpv's reads, which libmpv takes as the end
                    // of the media: tell Servo it is an error instead.
                    if !data_will_come {
                        let _ = self.sender.send(PlayerEvent::Error(format!(
                            "MPV backend: the media cannot be fetched from byte {offset}"
                        )));
                    }
                    let sender = self.sender.clone();
                    return SeekReply {
                        data_will_come,
                        // Servo waits for this before pushing the data from `offset`.
                        ack: Box::new(move || {
                            let _ = ack.send(());
                            // The seek started a new fetch, whose data Servo keeps until
                            // it is asked for it again.
                            if data_will_come {
                                let _ = sender.send(PlayerEvent::NeedData);
                            }
                        }),
                    };
                },
                Err(TryReceiveError::Empty) if !bridge.is_cancelled() => {},
                Err(_) => return refused(),
            }
        }
    }
}

/// A libmpv instance with the thread that forwards its events.
struct Instance {
    /// Only kept for its `Drop`. Declared first so that rendering stops, and the render
    /// context is freed, before anything else of the instance goes away.
    _render: Option<RenderThread>,
    /// Only kept for its `Drop`. Declared before `handle` so the thread is stopped and
    /// joined before `handle` is released, which destroys the instance.
    _events: EventThread,
    handle: Arc<MpvHandle>,
}

impl Deref for Instance {
    type Target = MpvHandle;

    fn deref(&self) -> &MpvHandle {
        &self.handle
    }
}

/// mpv applies a cubic curve to its `volume` property (gain = (volume / 100)³), while an
/// HTML volume is a linear gain in [0, 1]. Taking the cube root makes the two match.
fn html_to_mpv_volume(volume: f64) -> f64 {
    100.0 * volume.clamp(0.0, 1.0).cbrt()
}

fn mpv_to_html_volume(volume: f64) -> f64 {
    (volume / 100.0).powi(3)
}

/// Servo accepts playback rates up to 64, while mpv's `speed` goes from 0.01 to 100.
fn playback_rate_to_mpv_speed(playback_rate: f64) -> f64 {
    playback_rate.clamp(0.01, 100.0)
}

fn backend_error(error: MpvError) -> PlayerError {
    PlayerError::Backend(format!("MPV backend: {error}"))
}

fn not_implemented(operation: &str) -> PlayerError {
    PlayerError::Backend(format!("MPV backend: {operation} is not implemented yet"))
}

impl Player for MpvPlayer {
    fn play(&self) -> Result<(), PlayerError> {
        let handle = self.handle()?;
        if self.playback_rate.get() == 0.0 {
            // The media element plays, but its position does not advance: libmpv stays
            // paused, so it reports no change.
            if !self.paused_for_zero_rate.swap(true, Ordering::AcqRel) {
                let _ = self
                    .sender
                    .send(PlayerEvent::StateChanged(PlaybackState::Playing));
            }
        } else {
            handle.set_flag("pause", false).map_err(backend_error)?;
        }
        self.resume_after_suspend.set(false);
        Ok(())
    }

    fn pause(&self) -> Result<(), PlayerError> {
        self.handle()?
            .set_flag("pause", true)
            .map_err(backend_error)?;
        self.end_zero_rate_pause();
        self.resume_after_suspend.set(false);
        Ok(())
    }

    fn paused(&self) -> bool {
        // Without a libmpv instance nothing ever played: don't start one just to answer.
        let Some(handle) = self.handle.get() else {
            return DEFAULT_PAUSED;
        };
        if self.paused_for_zero_rate.load(Ordering::Acquire) {
            return false;
        }
        handle.get_flag("pause").unwrap_or_else(|error| {
            warn!("MPV backend: cannot read the pause state: {error}");
            DEFAULT_PAUSED
        })
    }

    fn can_resume(&self) -> bool {
        self.resume_after_suspend.get()
    }

    fn stop(&self) -> Result<(), PlayerError> {
        // Without a libmpv instance nothing ever played: there is nothing to stop.
        let Some(handle) = self.handle.get() else {
            return Ok(());
        };
        handle.set_flag("pause", true).map_err(backend_error)?;
        self.end_zero_rate_pause();
        self.resume_after_suspend.set(false);
        // Seeking needs a loaded file. When mpv is idle, pausing is all there is to do.
        if !handle.get_flag("idle-active").map_err(backend_error)? {
            handle
                .command(&["seek", "0", "absolute"])
                .map_err(backend_error)?;
        }
        Ok(())
    }

    fn seek(&self, time: f64) -> Result<(), PlayerError> {
        // Servo only seeks within `seekable`, so once libmpv loaded the media.
        let Some(handle) = self.handle.get() else {
            return Err(PlayerError::Backend(
                "MPV backend: there is no media to seek".to_owned(),
            ));
        };
        // `exact`: Servo ignores a `SeekDone` more than half a second away from `time`,
        // which a seek to the nearest keyframe could be.
        handle
            .command(&["seek", &time.to_string(), "absolute+exact"])
            .map_err(backend_error)
    }

    fn seekable(&self) -> Vec<Range<f64>> {
        // Servo does not seek outside of these ranges: none when the media cannot be
        // fetched from another offset, or its duration is not known yet.
        if !self.seekable.get() {
            return vec![];
        }
        match self.handle.get().map(|handle| handle.get_node("duration")) {
            Some(Ok(Node::Double(duration))) => vec![0.0..duration],
            _ => vec![],
        }
    }

    fn set_mute(&self, muted: bool) -> Result<(), PlayerError> {
        if let Some(handle) = self.handle.get() {
            handle.set_flag("mute", muted).map_err(backend_error)?;
        }
        self.muted.set(muted);
        Ok(())
    }

    fn muted(&self) -> bool {
        match self.handle.get().map(|handle| handle.get_node("mute")) {
            Some(Ok(Node::Flag(muted))) => muted,
            _ => self.muted.get(),
        }
    }

    fn set_volume(&self, volume: f64) -> Result<(), PlayerError> {
        if let Some(handle) = self.handle.get() {
            handle
                .set_double("volume", html_to_mpv_volume(volume))
                .map_err(backend_error)?;
        }
        self.volume.set(volume.clamp(0.0, 1.0));
        Ok(())
    }

    fn volume(&self) -> f64 {
        match self.handle.get().map(|handle| handle.get_node("volume")) {
            Some(Ok(Node::Double(volume))) => mpv_to_html_volume(volume),
            _ => self.volume.get(),
        }
    }

    fn set_input_size(&self, size: u64) -> Result<(), PlayerError> {
        self.bridge.set_size(size);
        Ok(())
    }

    fn set_seekable(&self, seekable: bool) -> Result<(), PlayerError> {
        // Without it, the bridge answers libmpv's seeks with MPV_ERROR_UNSUPPORTED, without
        // asking Servo: libmpv then reads the stream like a pipe.
        self.bridge.set_seekable(seekable);
        self.seekable.set(seekable);
        Ok(())
    }

    fn set_download_buffering_enabled(&self, _enabled: bool) -> Result<(), PlayerError> {
        // mpv manages its own demuxer cache, there is no download buffering to toggle.
        Ok(())
    }

    fn set_playback_rate(&self, playback_rate: f64) -> Result<(), PlayerError> {
        // mpv can play backwards (`play-direction=backward`), but it needs the whole media
        // in its cache, which the bridge does not guarantee.
        if playback_rate < 0.0 {
            return Err(PlayerError::Backend(
                "MPV backend: negative playback rates are not supported".to_owned(),
            ));
        }
        if let Some(handle) = self.handle.get() {
            if playback_rate > 0.0 {
                handle
                    .set_double("speed", playback_rate_to_mpv_speed(playback_rate))
                    .map_err(backend_error)?;
            }
            // At a rate of 0, the media element still plays but does not advance: pause
            // libmpv without Servo seeing it, and resume once the rate goes back up.
            if playback_rate == 0.0 {
                if !handle.get_flag("pause").map_err(backend_error)? {
                    self.paused_for_zero_rate.store(true, Ordering::Release);
                    handle.set_flag("pause", true).map_err(backend_error)?;
                }
            } else if self.paused_for_zero_rate.load(Ordering::Acquire) {
                handle.set_flag("pause", false).map_err(backend_error)?;
                self.paused_for_zero_rate.store(false, Ordering::Release);
            }
        }
        self.playback_rate.set(playback_rate);
        Ok(())
    }

    fn playback_rate(&self) -> f64 {
        // Not mpv's `speed`, which cannot be 0.
        self.playback_rate.get()
    }

    fn push_data(&self, data: Vec<u8>) -> Result<(), PlayerError> {
        self.bridge.push(data);
        // libmpv starts with the first bytes: Servo only calls `play` once it has the
        // metadata, which libmpv only reports once it loaded the media.
        if !self.loading.get() {
            self.handle()?
                .command(&["loadfile", &format!("aether-media://{}", self.id)])
                .map_err(backend_error)?;
            self.loading.set(true);
        }
        Ok(())
    }

    fn end_of_stream(&self) -> Result<(), PlayerError> {
        self.bridge.end_of_stream();
        Ok(())
    }

    fn buffered(&self) -> Vec<Range<f64>> {
        let Some(Ok(state)) = self
            .handle
            .get()
            .map(|handle| handle.get_node("demuxer-cache-state"))
        else {
            return vec![];
        };
        let Some(Node::Array(ranges)) = state.get("seekable-ranges") else {
            return vec![];
        };
        ranges
            .iter()
            .filter_map(|range| match (range.get("start"), range.get("end")) {
                (Some(Node::Double(start)), Some(Node::Double(end))) if start <= end => {
                    Some(*start..*end)
                },
                _ => None,
            })
            .collect()
    }

    fn set_stream(&self, _stream: &MediaStreamId, _only_stream: bool) -> Result<(), PlayerError> {
        // libmpv cannot consume servo-media streams (getUserMedia, WebRTC).
        Err(PlayerError::SetStreamFailed)
    }

    fn render_use_gl(&self) -> bool {
        false
    }

    fn set_audio_track(&self, _stream_index: i32, _enabled: bool) -> Result<(), PlayerError> {
        Err(not_implemented("set_audio_track"))
    }

    fn set_video_track(&self, _stream_index: i32, _enabled: bool) -> Result<(), PlayerError> {
        Err(not_implemented("set_video_track"))
    }
}

impl MediaInstance for MpvPlayer {
    fn get_id(&self) -> usize {
        self.id
    }

    fn mute(&self, val: bool) -> Result<(), MediaInstanceError> {
        self.set_mute(val).map_err(|_| MediaInstanceError)
    }

    fn suspend(&self) -> Result<(), MediaInstanceError> {
        if self.paused() {
            return Ok(());
        }
        self.pause().map_err(|_| MediaInstanceError)?;
        self.resume_after_suspend.set(true);
        Ok(())
    }

    fn resume(&self) -> Result<(), MediaInstanceError> {
        if !self.can_resume() {
            return Ok(());
        }
        self.play().map_err(|_| MediaInstanceError)
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        // libmpv's demuxer may be waiting for data that will never come: wake it up
        // before the event thread and the instance are torn down.
        self.bridge.cancel();

        // The backend never holds the table lock while a player can be dropped (see
        // `MpvBackend::live_instances`), so this cannot deadlock.
        let Some(instances) = self.instances.upgrade() else {
            return;
        };
        let Ok(mut instances) = instances.lock() else {
            return;
        };
        if let Some(players) = instances.get_mut(&self.context_id) {
            players.retain(|(id, _)| *id != self.id);
            if players.is_empty() {
                instances.remove(&self.context_id);
            }
        }
    }
}

#[cfg(all(test, has_libmpv))]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use servo_base::generic_channel::GenericReceiver;
    use servo_media_player::PlaybackState;
    use servo_media_player::metadata::Metadata;

    use super::*;

    /// A player whose libmpv instance never opens an audio output.
    fn player_with(options: &[(&'static str, &'static str)]) -> MpvPlayer {
        MpvPlayer::new(
            0,
            ClientContextId::build(1, 1),
            Weak::new(),
            Arc::from(options),
            GenericCallback::new(|_| {}).unwrap(),
            None,
        )
    }

    /// The real player options, without an audio output.
    fn options() -> Vec<(&'static str, &'static str)> {
        crate::BASE_OPTIONS
            .iter()
            .chain(crate::PLAYER_OPTIONS)
            .chain(&[("ao", "null")])
            .copied()
            .collect()
    }

    fn player() -> MpvPlayer {
        player_with(&options())
    }

    /// Drops every frame.
    #[derive(MallocSizeOf)]
    struct NoFrames;

    impl VideoFrameRenderer for NoFrames {
        fn render(&mut self, _frame: servo_media_player::video::VideoFrame) {}
    }

    /// A player for a `<video>` element, whose renderer is kept alive by the returned `Arc`.
    fn video_player() -> (MpvPlayer, Arc<Mutex<dyn VideoFrameRenderer>>) {
        let renderer: Arc<Mutex<dyn VideoFrameRenderer>> = Arc::new(Mutex::new(NoFrames));
        let player = MpvPlayer::new(
            0,
            ClientContextId::build(1, 1),
            Weak::new(),
            Arc::from(options()),
            GenericCallback::new(|_| {}).unwrap(),
            Some(Arc::downgrade(&renderer)),
        );
        (player, renderer)
    }

    /// Whether the instance of `player` already has a render context: render.h allows
    /// only one per instance.
    fn has_render_context(player: &MpvPlayer) -> bool {
        player.handle().unwrap();
        let handle = player.handle.get().unwrap().handle.clone();
        crate::handle::RenderContext::new(handle, || {}).is_err()
    }

    #[test]
    fn audio_players_do_not_decode_video() {
        let player = player_with(&options());
        assert!(!has_render_context(&player));
        assert_eq!(
            player.handle().unwrap().get_node("options/vid"),
            Ok(Node::Flag(false))
        );
    }

    #[test]
    fn video_players_render_video() {
        let (player, _renderer) = video_player();
        assert!(has_render_context(&player));
        assert_eq!(
            player.handle().unwrap().get_node("options/vid"),
            Ok(Node::String("auto".to_owned()))
        );
    }

    /// Keeps the size of each frame it is given.
    #[derive(Default, MallocSizeOf)]
    struct FrameSizes(Vec<(i32, i32)>);

    impl VideoFrameRenderer for FrameSizes {
        fn render(&mut self, frame: servo_media_player::video::VideoFrame) {
            self.0.push((frame.get_width(), frame.get_height()));
        }
    }

    /// A `<video>` player whose media is fetched by a [`FakeServo`], which answers seeks
    /// with `answer`. The returned frames are kept by its renderer.
    fn load_video(
        name: &str,
        answer: SeekAnswer,
    ) -> (MpvPlayer, FakeServo, Arc<Mutex<FrameSizes>>) {
        let sizes = Arc::new(Mutex::new(FrameSizes::default()));
        let renderer: Arc<Mutex<dyn VideoFrameRenderer>> = sizes.clone();
        let (sender, events) = GenericCallback::new_blocking().unwrap();
        let player = MpvPlayer::new(
            0,
            ClientContextId::build(1, 1),
            Weak::new(),
            Arc::from(options()),
            sender,
            Some(Arc::downgrade(&renderer)),
        );
        let data =
            std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(WPT).join(name)).unwrap();
        let servo = FakeServo::load(&player, events, data, true);
        servo.answer_with(answer);
        (player, servo, sizes)
    }

    /// Drops `player` on another thread, failing the test if that blocks, then checks that
    /// nothing of it is left: neither the render thread, which holds the renderer, nor
    /// anything that sends events, which ends the event channel.
    fn drop_completely(
        player: MpvPlayer,
        events: std::sync::mpsc::Receiver<PlayerEvent>,
        frames: &Arc<Mutex<FrameSizes>>,
    ) {
        let (dropped, done) = std::sync::mpsc::channel();
        thread::spawn(move || {
            drop(player);
            let _ = dropped.send(());
        });
        done.recv_timeout(Duration::from_secs(5))
            .expect("dropping the player should not block");
        assert_eq!(
            Arc::weak_count(frames),
            0,
            "the renderer is still referenced after the player is gone"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(_) => {},
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("events are still sent after the player is gone")
                },
            }
        }
    }

    const LONG_VIDEO: &str = "media/movie_300.webm";
    const SHORT_AUDIO: &str = "media/sound_0.oga";

    #[test]
    fn a_video_player_is_dropped_before_its_first_frame() {
        let sizes = Arc::new(Mutex::new(FrameSizes::default()));
        let renderer: Arc<Mutex<dyn VideoFrameRenderer>> = sizes.clone();
        let (sender, events) = GenericCallback::new_blocking().unwrap();
        let player = MpvPlayer::new(
            0,
            ClientContextId::build(1, 1),
            Weak::new(),
            Arc::from(options()),
            sender,
            Some(Arc::downgrade(&renderer)),
        );
        let data = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(WPT)
                .join(LONG_VIDEO),
        )
        .unwrap();
        // Not enough for libmpv to open the media: the render context exists, but its
        // demuxer waits for more.
        player.set_input_size(data.len() as u64).unwrap();
        player.push_data(data[..1024].to_vec()).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert!(sizes.lock().unwrap().0.is_empty());

        // Forwards the events like a `FakeServo`, which needs the media to load.
        let (forward, forwarded) = std::sync::mpsc::channel();
        thread::spawn(move || {
            while let Ok(event) = events.recv() {
                let _ = forward.send(event);
            }
        });
        drop_completely(player, forwarded, &sizes);
    }

    #[test]
    fn a_video_player_is_dropped_while_playing() {
        let (player, servo, sizes) = load_video(LONG_VIDEO, SeekAnswer::Fetch);
        player.play().unwrap();
        wait_until("a few frames", || sizes.lock().unwrap().0.len() > 5);
        drop_completely(player, servo.events, &sizes);
    }

    #[test]
    fn a_video_player_is_dropped_while_seeking() {
        // Servo never answers: libmpv's demuxer waits for the data from the new position,
        // while the render thread waits for a frame.
        let (player, servo, sizes) = load_video(LONG_VIDEO, SeekAnswer::Never);
        player.play().unwrap();
        wait_until("a first frame", || !sizes.lock().unwrap().0.is_empty());
        player.seek(250.0).unwrap();
        servo.expect_seek();
        drop_completely(player, servo.events, &sizes);
    }

    /// Seeks as fast as dragging the progress bar does.
    #[test]
    fn a_burst_of_seeks_ends_at_the_last_position() {
        const LAST: f64 = 123.0;
        let (player, servo, sizes) = load_video(LONG_VIDEO, SeekAnswer::Fetch);
        wait_until("a first frame", || !sizes.lock().unwrap().0.is_empty());

        // 50 seeks in 2 s, back and forth.
        for i in 0..49 {
            let target = if i % 2 == 0 {
                290.0 - 5.0 * f64::from(i)
            } else {
                5.0 * f64::from(i)
            };
            player.seek(target).unwrap();
            thread::sleep(Duration::from_millis(40));
        }
        player.seek(LAST).unwrap();

        let mut seeks = 0;
        // Servo only fetches the data of a seek once asked to, after the ack.
        let mut waiting_for_need_data = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let timeout = deadline.saturating_duration_since(Instant::now());
            match servo.events.recv_timeout(timeout) {
                Ok(PlayerEvent::SeekData(..)) => {
                    assert!(!waiting_for_need_data, "seek {seeks} got no NeedData");
                    waiting_for_need_data = true;
                    seeks += 1;
                },
                Ok(PlayerEvent::NeedData) => waiting_for_need_data = false,
                Ok(PlayerEvent::SeekDone(position)) if (position - LAST).abs() < 0.5 => break,
                Ok(_) => {},
                Err(_) => panic!("no seek to the last position"),
            }
        }
        assert!(seeks > 0, "no seek fetched the media again");

        // Nothing of an earlier seek comes after the last one.
        thread::sleep(Duration::from_millis(500));
        for event in servo.events.try_iter() {
            if let PlayerEvent::SeekDone(position) = event {
                assert!((position - LAST).abs() < 0.5, "a later seek to {position}");
            }
        }
        let position = player.handle.get().unwrap().get_node("time-pos");
        assert!(
            matches!(position, Ok(Node::Double(position)) if (position - LAST).abs() < 0.5),
            "{position:?}"
        );
        // Only the last fetch, if not done yet, and the thread that answers seeks are left.
        assert!(servo.threads() <= 2, "{} threads", servo.threads());

        let (data, events) = (servo.data, servo.events);
        drop_completely(player, events, &sizes);
        wait_until("the fetches to stop", || Arc::strong_count(&data) == 1);
    }

    /// A player whose seek is never answered can still be dropped.
    #[test]
    fn a_burst_of_seeks_that_servo_stops_answering_does_not_block() {
        let (player, servo, sizes) = load_video(LONG_VIDEO, SeekAnswer::Fetch);
        wait_until("a first frame", || !sizes.lock().unwrap().0.is_empty());
        for i in 0..25 {
            player.seek(5.0 + 10.0 * f64::from(i)).unwrap();
            thread::sleep(Duration::from_millis(40));
        }

        servo.answer_with(SeekAnswer::Never);
        for i in 0..25 {
            player.seek(290.0 - 10.0 * f64::from(i)).unwrap();
            thread::sleep(Duration::from_millis(40));
        }
        // libmpv's demuxer now waits for an answer that never comes.
        servo.expect_seek();

        let (data, events) = (servo.data, servo.events);
        drop_completely(player, events, &sizes);
        wait_until("the fetches to stop", || Arc::strong_count(&data) == 1);
    }

    #[test]
    fn video_players_are_created_and_dropped_repeatedly() {
        for _ in 0..100 {
            let (player, servo, sizes) = load_video("media/2x2-green.webm", SeekAnswer::Fetch);
            player.play().unwrap();
            drop_completely(player, servo.events, &sizes);
        }
    }

    #[derive(Default, MallocSizeOf)]
    struct FrameSums(Vec<u64>);

    impl VideoFrameRenderer for FrameSums {
        fn render(&mut self, frame: servo_media_player::video::VideoFrame) {
            let sum = frame.get_data().iter().fold(0u64, |sum, byte| {
                sum.wrapping_mul(31).wrapping_add(u64::from(*byte))
            });
            self.0.push(sum);
        }
    }

    impl FrameSums {
        fn last(&self) -> Option<u64> {
            self.0.last().copied()
        }
    }

    fn paused_counting_video() -> (MpvPlayer, FakeServo, Arc<Mutex<FrameSums>>) {
        paused_video("media/counting.mp4")
    }

    fn paused_video(path: &str) -> (MpvPlayer, FakeServo, Arc<Mutex<FrameSums>>) {
        let frames = Arc::new(Mutex::new(FrameSums::default()));
        let renderer: Arc<Mutex<dyn VideoFrameRenderer>> = frames.clone();
        let (sender, events) = GenericCallback::new_blocking().unwrap();
        let player = MpvPlayer::new(
            0,
            ClientContextId::build(1, 1),
            Weak::new(),
            Arc::from(options()),
            sender,
            Some(Arc::downgrade(&renderer)),
        );
        let data =
            std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(WPT).join(path)).unwrap();
        let servo = FakeServo::load(&player, events, data, true);
        (player, servo, frames)
    }

    fn volume_and_mute_leave_the_picture_playing(path: &str) {
        let (player, servo, frames) = paused_video(path);
        player.play().unwrap();
        let rendered = || frames.lock().unwrap().0.len();
        wait_until("frames while playing", || rendered() > 3);
        let handle = player.handle.get().unwrap();

        player.set_mute(true).unwrap();
        player.set_volume(0.125).unwrap();
        assert_eq!(handle.get_node("mute"), Ok(Node::Flag(true)));
        assert_eq!(handle.get_node("volume"), Ok(Node::Double(50.0)));
        let muted_at = rendered();
        wait_until("frames while muted", || rendered() > muted_at + 3);

        player.set_mute(false).unwrap();
        player.set_volume(1.0).unwrap();
        assert_eq!(handle.get_node("mute"), Ok(Node::Flag(false)));
        assert_eq!(handle.get_node("volume"), Ok(Node::Double(100.0)));
        let unmuted_at = rendered();
        wait_until("frames once unmuted", || rendered() > unmuted_at + 3);

        let errors: Vec<_> = servo
            .events
            .try_iter()
            .filter(|event| matches!(event, PlayerEvent::Error(_)))
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn volume_and_mute_leave_a_video_playing() {
        volume_and_mute_leave_the_picture_playing("media/movie_5.mp4");
    }

    #[test]
    fn volume_and_mute_work_on_a_video_without_sound() {
        volume_and_mute_leave_the_picture_playing("media/counting.mp4");
    }

    #[test]
    fn a_paused_video_shows_its_first_frame() {
        let (player, _servo, frames) = paused_counting_video();
        wait_until("the first frame", || {
            frames.lock().unwrap().last().is_some()
        });
        assert!(player.paused());
    }

    #[test]
    fn a_paused_video_renders_no_more_frames() {
        let (player, servo, frames) = paused_counting_video();
        player.play().unwrap();
        servo.expect("the playing state", |event| {
            matches!(event, PlayerEvent::StateChanged(PlaybackState::Playing))
        });
        wait_until("frames while playing", || {
            frames.lock().unwrap().0.len() > 5
        });

        player.pause().unwrap();
        servo.expect("the paused state", |event| {
            matches!(event, PlayerEvent::StateChanged(PlaybackState::Paused))
        });
        // A frame already due when playback paused may still be rendered.
        thread::sleep(Duration::from_millis(300));
        let rendered = frames.lock().unwrap().0.len();
        thread::sleep(Duration::from_secs(1));
        assert_eq!(frames.lock().unwrap().0.len(), rendered);
    }

    #[test]
    fn a_seek_while_paused_shows_the_frame_at_the_new_position() {
        let (player, servo, frames) = paused_counting_video();
        wait_until("the first frame", || {
            frames.lock().unwrap().last().is_some()
        });
        let first = frames.lock().unwrap().last();

        player.seek(5.0).unwrap();
        // libmpv also reports a `SeekDone` at 0 s when the file starts.
        let PlayerEvent::SeekDone(position) = servo.expect(
            "the end of the seek",
            |event| matches!(event, PlayerEvent::SeekDone(position) if *position > 0.0),
        ) else {
            unreachable!()
        };
        assert!(
            (position - 5.0).abs() < 0.1,
            "the seek to 5 s ended at {position} s"
        );
        // The first frame may be rendered again meanwhile: wait for another picture.
        wait_until("the frame at the new position", || {
            frames.lock().unwrap().last() != first
        });
        assert!(player.paused());
    }

    /// The size of a frame, its middle pixel and a pixel near its top left corner in BGRA,
    /// and whether all its pixels are opaque.
    #[derive(Clone, Copy, Debug, MallocSizeOf)]
    struct FramePixel {
        size: (i32, i32),
        middle: [u8; 4],
        top_left: [u8; 4],
        opaque: bool,
    }

    fn is_green([blue, green, red, _]: [u8; 4]) -> bool {
        green > 100 && blue < 60 && red < 60
    }

    impl FramePixel {
        fn is_green(&self) -> bool {
            is_green(self.middle)
        }

        fn is_red(&self) -> bool {
            let [blue, green, red, _] = self.middle;
            red > 100 && blue < 60 && green < 60
        }
    }

    #[derive(Default, MallocSizeOf)]
    struct FramePixels(Vec<FramePixel>);

    impl VideoFrameRenderer for FramePixels {
        fn render(&mut self, frame: servo_media_player::video::VideoFrame) {
            let (width, height) = (frame.get_width(), frame.get_height());
            let data = frame.get_data();
            let pixel = |x: i32, y: i32| {
                let start = ((y * width + x) * 4) as usize;
                data[start..start + 4].try_into().unwrap()
            };
            self.0.push(FramePixel {
                size: (width, height),
                middle: pixel(width / 2, height / 2),
                // Away from the edges, where chroma subsampling blends colors.
                top_left: pixel(4.min(width - 1), 4.min(height - 1)),
                opaque: data.chunks(4).all(|pixel| pixel[3] == u8::MAX),
            });
        }
    }

    /// A `<video>` player for a WPT file, loaded through the path Servo uses and playing.
    fn playing_reference_video(path: &str) -> (MpvPlayer, FakeServo, Arc<Mutex<FramePixels>>) {
        playing_video(&Path::new(env!("CARGO_MANIFEST_DIR")).join(WPT).join(path))
    }

    fn playing_video(path: &Path) -> (MpvPlayer, FakeServo, Arc<Mutex<FramePixels>>) {
        let frames = Arc::new(Mutex::new(FramePixels::default()));
        let renderer: Arc<Mutex<dyn VideoFrameRenderer>> = frames.clone();
        let (sender, events) = GenericCallback::new_blocking().unwrap();
        let player = MpvPlayer::new(
            0,
            ClientContextId::build(1, 1),
            Weak::new(),
            Arc::from(options()),
            sender,
            Some(Arc::downgrade(&renderer)),
        );
        let data = std::fs::read(path).unwrap();
        let servo = FakeServo::load(&player, events, data, true);
        player.play().unwrap();
        (player, servo, frames)
    }

    #[test]
    fn the_green_video_renders_opaque_green_frames() {
        let (_player, servo, frames) = playing_reference_video("media/2x2-green.webm");
        servo.expect("the end", |event| matches!(event, PlayerEvent::EndOfStream));
        let frames = &frames.lock().unwrap().0;
        assert!(!frames.is_empty());
        for frame in frames {
            assert_eq!(frame.size, (2, 2));
            assert!(frame.is_green() && frame.opaque, "{frame:?}");
        }
    }

    #[test]
    fn video_frames_follow_the_size_of_the_video() {
        let (_player, servo, frames) =
            playing_reference_video("media/400x300-red-resize-200x150-green.webm");
        assert_eq!((servo.metadata.width, servo.metadata.height), (400, 300));
        servo.expect("the end", |event| matches!(event, PlayerEvent::EndOfStream));
        let frames = &frames.lock().unwrap().0;
        assert!(frames.iter().all(|frame| frame.opaque));

        let resized = frames
            .iter()
            .position(|frame| frame.size == (200, 150))
            .expect("a frame at the new size");
        assert!(resized > 0);
        assert!(
            frames[..resized]
                .iter()
                .all(|frame| frame.size == (400, 300) && frame.is_red())
        );
        assert!(
            frames[resized..]
                .iter()
                .all(|frame| frame.size == (200, 150))
        );
        // The last red frame is rendered again at the new size, then libmpv shows a black
        // frame while it reconfigures.
        let green = frames[resized..]
            .iter()
            .position(FramePixel::is_green)
            .expect("a green frame");
        assert!(green <= 2, "{:?}", &frames[resized..resized + green]);
        assert!(frames[resized + green..].iter().all(FramePixel::is_green));
    }

    /// Like phone videos, these have a display rotation: libmpv's software renderer aborts
    /// on them unless the frames are turned before it. Made with FFmpeg 9 from 64x32 blue
    /// clips with a green square where the top left corner of the turned picture is, e.g.
    /// for `rotated-270.mp4`:
    /// ```sh
    /// ffmpeg -f lavfi -i "color=c=blue:s=64x32:rate=15:duration=1,drawbox=x=48:y=0:w=16:h=16:c=lime:t=fill" \
    ///   -f lavfi -i sine=frequency=440:sample_rate=48000:duration=1 \
    ///   -map_metadata -1 -fflags +bitexact -c:v libx264 -preset veryslow -crf 35 \
    ///   -pix_fmt yuv420p -g 15 -c:a libopus -ac 1 -b:a 16k base.mp4
    /// ffmpeg -display_rotation 90 -i base.mp4 -map_metadata -1 -fflags +bitexact -c copy rotated-270.mp4
    /// ```
    /// `rotated-90.mp4` has its square at x=0:y=16 and `-display_rotation 270`, and
    /// `rotated-180.mp4` at x=48:y=16 and `-display_rotation 180`: FFmpeg turns
    /// counter-clockwise, mpv's rotations are clockwise.
    #[test]
    fn rotated_videos_are_turned() {
        for (name, size) in [
            ("rotated-90.mp4", (32, 64)),
            ("rotated-180.mp4", (64, 32)),
            ("rotated-270.mp4", (32, 64)),
        ] {
            let (_player, servo, frames) = playing_video(
                &Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(FIXTURES)
                    .join(name),
            );
            assert_eq!(
                (servo.metadata.width as i32, servo.metadata.height as i32),
                size,
                "{name}"
            );
            servo.expect("the end", |event| matches!(event, PlayerEvent::EndOfStream));
            let frames = &frames.lock().unwrap().0;
            assert!(!frames.is_empty(), "{name}");
            for frame in frames {
                assert_eq!(frame.size, size, "{name}");
                assert!(is_green(frame.top_left), "{name}: {frame:?}");
            }
        }
    }

    #[test]
    fn a_video_renders_about_one_frame_per_frame_of_the_media() {
        let (_player, servo, frames) =
            playing_reference_video("media/test-av-384k-44100Hz-1ch-320x240-30fps-10kfr.webm");
        let expected = servo.metadata.duration.unwrap().as_secs_f64() * 30.0;
        servo.expect("the end", |event| matches!(event, PlayerEvent::EndOfStream));
        let rendered = frames.lock().unwrap().0.len() as f64;
        assert!(
            (0.8 * expected..=1.1 * expected).contains(&rendered),
            "{rendered} frames for about {expected}"
        );
    }

    #[test]
    fn a_player_without_renderer_plays_a_video_without_rendering_it() {
        let (player, events) = player_with_events();
        let data = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(WPT)
                .join("media/movie_5.webm"),
        )
        .unwrap();
        let servo = FakeServo::load(&player, events, data, true);
        player.play().unwrap();
        servo.expect(
            "the position to advance",
            |event| matches!(event, PlayerEvent::PositionChanged(position) if *position > 0.0),
        );
        assert!(player.handle.get().unwrap()._render.is_none());
        assert!(!has_render_context(&player));
    }

    /// A player whose events are received by the test.
    fn player_with_events() -> (MpvPlayer, GenericReceiver<PlayerEvent>) {
        player_with_events_and_options(&options())
    }

    fn player_with_events_and_options(
        options: &[(&'static str, &'static str)],
    ) -> (MpvPlayer, GenericReceiver<PlayerEvent>) {
        let (sender, receiver) = GenericCallback::new_blocking().unwrap();
        let player = MpvPlayer::new(
            0,
            ClientContextId::build(1, 1),
            Weak::new(),
            Arc::from(options),
            sender,
            None,
        );
        (player, receiver)
    }

    fn test_file() -> Vec<u8> {
        std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../../tests/wpt/tests/media/sine440.mp3"),
        )
        .unwrap()
    }

    /// Five minutes of a 440 Hz sine as an 8 kHz mono WAV, about 4.8 MB: much more than
    /// libmpv reads to open it, so that a seek can go past what Servo fetched so far.
    /// WAV, because FFmpeg seeks it by computing the byte offset of the target time, so a
    /// seek always reaches the stream, while it may read an MP3 up to the target instead.
    fn long_test_file() -> Vec<u8> {
        sine_wav(300)
    }

    /// `seconds` of a 440 Hz sine as an 8 kHz mono WAV: 16 kB per second.
    fn sine_wav(seconds: u32) -> Vec<u8> {
        sine_wav_with(seconds, 8000, 1)
    }

    /// `seconds` of a 440 Hz sine as a 16-bit WAV of `rate` Hz and `channels` channels.
    fn sine_wav_with(seconds: u32, rate: u32, channels: u16) -> Vec<u8> {
        let samples = (0..rate * seconds).map(|i| {
            let time = f64::from(i) / f64::from(rate);
            ((time * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16
        });
        let frame_size = 2 * u32::from(channels);
        let data_size = rate * seconds * frame_size;
        let mut wav = Vec::with_capacity(44 + data_size as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_size).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * frame_size).to_le_bytes()); // Bytes per second
        wav.extend_from_slice(&(frame_size as u16).to_le_bytes()); // Bytes per frame
        wav.extend_from_slice(&16u16.to_le_bytes()); // Bits per sample
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_size.to_le_bytes());
        for sample in samples {
            for _ in 0..channels {
                wav.extend_from_slice(&sample.to_le_bytes());
            }
        }
        wav
    }

    /// Pushes a whole file as Servo does: its size, then chunks of it, then its end.
    fn push_file(player: &MpvPlayer, data: &[u8]) {
        player.set_input_size(data.len() as u64).unwrap();
        for chunk in data.chunks(16 * 1024) {
            player.push_data(chunk.to_vec()).unwrap();
        }
        player.end_of_stream().unwrap();
    }

    /// Skips events until one matches, failing the test after a few seconds.
    fn expect_event(
        receiver: &GenericReceiver<PlayerEvent>,
        what: &str,
        matches: impl Fn(&PlayerEvent) -> bool,
    ) -> PlayerEvent {
        next_matching(
            |timeout| receiver.try_recv_timeout(timeout).ok(),
            what,
            matches,
        )
    }

    fn next_matching(
        recv: impl Fn(Duration) -> Option<PlayerEvent>,
        what: &str,
        matches: impl Fn(&PlayerEvent) -> bool,
    ) -> PlayerEvent {
        next_matching_within(Duration::from_secs(5), recv, what, matches)
    }

    fn next_matching_within(
        timeout: Duration,
        recv: impl Fn(Duration) -> Option<PlayerEvent>,
        what: &str,
        matches: impl Fn(&PlayerEvent) -> bool,
    ) -> PlayerEvent {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let event = recv(remaining).unwrap_or_else(|| panic!("timed out waiting for {what}"));
            if matches(&event) {
                return event;
            }
        }
    }

    /// How a [`FakeServo`] answers `SeekData`.
    #[derive(Clone, Copy)]
    enum SeekAnswer {
        /// Unlock, then fetch the file from the requested offset, like Servo.
        Fetch,
        /// Unlock with a failure.
        Refuse,
        /// Keep the lock without ever answering.
        Never,
    }

    /// Plays Servo's part for a player: fetches its media over a slow network, answers its
    /// `SeekData`, and forwards every event to the test, `SeekData` included once
    /// answered.
    struct FakeServo {
        events: std::sync::mpsc::Receiver<PlayerEvent>,
        answer: Arc<Mutex<SeekAnswer>>,
        metadata: Metadata,
        /// Also held by each running fetch, and by the thread that answers seeks.
        data: Arc<Vec<u8>>,
    }

    /// How long a slow network takes to bring each 16 kB chunk.
    const SLOW_NETWORK: Duration = Duration::from_millis(10);

    /// Pushes `data` from `offset` in 16 kB chunks, one every `delay`, as a network would,
    /// until the file ends, the player is gone, or a newer fetch replaced this one.
    fn fetch(
        bridge: Weak<StreamBridge>,
        data: Arc<Vec<u8>>,
        offset: usize,
        fetches: Arc<AtomicUsize>,
        delay: Duration,
    ) {
        let fetch = fetches.fetch_add(1, Ordering::SeqCst) + 1;
        thread::spawn(move || {
            for chunk in data[offset..].chunks(16 * 1024) {
                thread::sleep(delay);
                let Some(bridge) = bridge.upgrade() else {
                    return;
                };
                if fetches.load(Ordering::SeqCst) != fetch {
                    return;
                }
                bridge.push(chunk.to_vec());
            }
            if let Some(bridge) = bridge.upgrade() &&
                fetches.load(Ordering::SeqCst) == fetch
            {
                bridge.end_of_stream();
            }
        });
    }

    impl FakeServo {
        /// Pushes the first bytes of `data` through the player, which starts libmpv, then
        /// fetches the rest. Seeks are answered with [`SeekAnswer::Fetch`], which libmpv
        /// needs to open a seekable stream: it looks at the end of the file first.
        fn load(
            player: &MpvPlayer,
            events: GenericReceiver<PlayerEvent>,
            data: Vec<u8>,
            seekable: bool,
        ) -> FakeServo {
            let data = Arc::new(data);
            // Weak, like Servo's media element: the test must be able to drop the player.
            let bridge = Arc::downgrade(&player.bridge);
            let fetches = Arc::new(AtomicUsize::new(0));
            let answer = Arc::new(Mutex::new(SeekAnswer::Fetch));
            let (forward, forwarded) = std::sync::mpsc::channel();

            player.set_seekable(seekable).unwrap();
            player.set_input_size(data.len() as u64).unwrap();
            let first_push = FIRST_PUSH.min(data.len());
            player.push_data(data[..first_push].to_vec()).unwrap();
            fetch(
                bridge.clone(),
                data.clone(),
                first_push,
                fetches.clone(),
                SLOW_NETWORK,
            );

            let current_answer = answer.clone();
            let media = data.clone();
            thread::spawn(move || {
                let mut kept_locks = vec![];
                while let Ok(event) = events.recv() {
                    if let PlayerEvent::SeekData(offset, ref lock) = event {
                        let answer = *current_answer.lock().unwrap();
                        match answer {
                            SeekAnswer::Fetch => {
                                lock.unlock(true);
                                fetch(
                                    bridge.clone(),
                                    data.clone(),
                                    offset as usize,
                                    fetches.clone(),
                                    SLOW_NETWORK,
                                );
                            },
                            SeekAnswer::Refuse => lock.unlock(false),
                            SeekAnswer::Never => kept_locks.push(lock.clone()),
                        }
                    }
                    if forward.send(event).is_err() {
                        return;
                    }
                }
            });
            let PlayerEvent::MetadataUpdated(metadata) = next_matching(
                |timeout| forwarded.recv_timeout(timeout).ok(),
                "the metadata",
                |event| matches!(event, PlayerEvent::MetadataUpdated(_)),
            ) else {
                unreachable!()
            };
            FakeServo {
                events: forwarded,
                answer,
                metadata,
                data: media,
            }
        }

        /// The running fetches, plus the thread that answers seeks while the player lives.
        fn threads(&self) -> usize {
            Arc::strong_count(&self.data) - 1
        }

        fn answer_with(&self, answer: SeekAnswer) {
            *self.answer.lock().unwrap() = answer;
        }

        fn expect(&self, what: &str, matches: impl Fn(&PlayerEvent) -> bool) -> PlayerEvent {
            next_matching(
                |timeout| self.events.recv_timeout(timeout).ok(),
                what,
                matches,
            )
        }

        fn expect_seek(&self) -> u64 {
            let PlayerEvent::SeekData(offset, _) =
                self.expect("a seek", |event| matches!(event, PlayerEvent::SeekData(..)))
            else {
                unreachable!()
            };
            offset
        }
    }

    /// What Servo pushes through the player before its fetch goes on.
    const FIRST_PUSH: usize = 16 * 1024;

    /// Loads a long seekable media through a [`FakeServo`], then answers seeks with
    /// `answer`.
    fn load_seekable(answer: SeekAnswer) -> (MpvPlayer, FakeServo) {
        let (player, events) = player_with_events();
        let servo = FakeServo::load(&player, events, long_test_file(), true);
        servo.answer_with(answer);
        (player, servo)
    }

    #[test]
    fn libmpv_is_only_started_when_needed() {
        let player = player();
        assert!(player.handle.get().is_none());
        player.play().unwrap();
        assert!(player.handle.get().is_some());
    }

    #[test]
    fn new_players_start_paused() {
        let player = player();
        let handle = player.handle().unwrap();
        assert_eq!(handle.get_node("pause"), Ok(Node::Flag(true)));
    }

    #[test]
    fn play_unpauses_libmpv() {
        let player = player();
        player.play().unwrap();
        let handle = player.handle.get().unwrap();
        assert_eq!(handle.get_node("pause"), Ok(Node::Flag(false)));
    }

    #[test]
    fn pause_pauses_libmpv() {
        let player = player();
        player.play().unwrap();
        assert!(!player.paused());
        player.pause().unwrap();
        assert!(player.paused());
        let handle = player.handle.get().unwrap();
        assert_eq!(handle.get_node("pause"), Ok(Node::Flag(true)));
    }

    #[test]
    fn paused_does_not_start_libmpv() {
        let player = player();
        assert!(player.paused());
        assert!(player.handle.get().is_none());
    }

    #[test]
    fn suspend_then_resume_restarts_a_playing_media() {
        let player = player();
        player.play().unwrap();
        player.suspend().unwrap();
        assert!(player.paused());
        assert!(player.can_resume());
        player.resume().unwrap();
        assert!(!player.paused());
        assert!(!player.can_resume());
    }

    #[test]
    fn resume_keeps_a_media_paused_by_the_page_paused() {
        let player = player();
        player.play().unwrap();
        player.pause().unwrap();
        player.suspend().unwrap();
        assert!(!player.can_resume());
        player.resume().unwrap();
        assert!(player.paused());
    }

    #[test]
    fn a_page_action_after_suspend_cancels_the_resume() {
        let player = player();
        player.play().unwrap();
        player.suspend().unwrap();
        player.pause().unwrap();
        player.resume().unwrap();
        assert!(player.paused());
    }

    #[test]
    fn suspend_and_resume_do_not_start_libmpv() {
        let player = player();
        player.suspend().unwrap();
        player.resume().unwrap();
        assert!(player.handle.get().is_none());
    }

    /// Waits until `condition` holds, failing the test after a few seconds.
    fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn time_pos(handle: &MpvHandle) -> Option<f64> {
        match handle.get_node("time-pos") {
            Ok(Node::Double(seconds)) => Some(seconds),
            _ => None,
        }
    }

    /// Loads a file directly, as the stream bridge will once it exists.
    fn load_test_file(player: &MpvPlayer) -> &MpvHandle {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../tests/wpt/tests/media/sine440.mp3");
        let handle = player.handle().unwrap();
        handle
            .command(&["loadfile", path.to_str().unwrap()])
            .unwrap();
        wait_until("the file to load", || handle.get_node("duration").is_ok());
        handle
    }

    #[test]
    fn stop_without_libmpv_does_not_start_it() {
        let player = player();
        player.stop().unwrap();
        assert!(player.handle.get().is_none());
    }

    #[test]
    fn stop_without_a_file_only_pauses() {
        let player = player();
        player.play().unwrap();
        player.stop().unwrap();
        assert!(player.paused());
    }

    #[test]
    fn stop_pauses_and_rewinds_a_loaded_file() {
        let player = player();
        let handle = load_test_file(&player);
        player.play().unwrap();
        wait_until("playback to advance", || {
            time_pos(handle).is_some_and(|seconds| seconds > 0.2)
        });

        player.stop().unwrap();
        assert!(player.paused());
        assert!(!player.can_resume());
        wait_until("the rewind", || {
            time_pos(handle).is_some_and(|seconds| seconds < 0.05)
        });
    }

    #[test]
    fn muting_does_not_start_libmpv() {
        let player = player();
        player.set_mute(true).unwrap();
        assert!(player.handle.get().is_none());
        assert!(player.muted());
    }

    #[test]
    fn mute_requested_before_start_is_applied_to_libmpv() {
        let player = player();
        player.set_mute(true).unwrap();
        player.play().unwrap();
        let handle = player.handle.get().unwrap();
        assert_eq!(handle.get_node("mute"), Ok(Node::Flag(true)));
    }

    #[test]
    fn set_mute_drives_the_libmpv_mute_property() {
        let player = player();
        player.play().unwrap();
        let handle = player.handle.get().unwrap();

        player.set_mute(true).unwrap();
        assert_eq!(handle.get_node("mute"), Ok(Node::Flag(true)));
        assert!(player.muted());

        player.set_mute(false).unwrap();
        assert_eq!(handle.get_node("mute"), Ok(Node::Flag(false)));
        assert!(!player.muted());
    }

    #[test]
    fn html_volume_is_converted_to_mpv_cubic_volume() {
        assert_eq!(html_to_mpv_volume(0.0), 0.0);
        assert_eq!(html_to_mpv_volume(1.0), 100.0);
        // cbrt(1/8) is 1/2, but libm's cbrt is not correctly rounded.
        assert!((html_to_mpv_volume(0.125) - 50.0).abs() < 1e-12);
        assert_eq!(mpv_to_html_volume(50.0), 0.125);
        assert_eq!(html_to_mpv_volume(-1.0), 0.0);
        assert_eq!(html_to_mpv_volume(2.0), 100.0);
    }

    #[test]
    fn volume_change_does_not_start_libmpv() {
        let player = player();
        player.set_volume(0.125).unwrap();
        assert!(player.handle.get().is_none());
        assert_eq!(player.volume(), 0.125);
    }

    #[test]
    fn volume_requested_before_start_is_applied_to_libmpv() {
        let player = player();
        player.set_volume(0.125).unwrap();
        player.play().unwrap();
        let handle = player.handle.get().unwrap();
        assert_eq!(handle.get_node("volume"), Ok(Node::Double(50.0)));
    }

    #[test]
    fn set_volume_drives_the_libmpv_volume_property() {
        let player = player();
        player.play().unwrap();
        let handle = player.handle.get().unwrap();

        player.set_volume(0.125).unwrap();
        assert_eq!(handle.get_node("volume"), Ok(Node::Double(50.0)));
        assert_eq!(player.volume(), 0.125);

        player.set_volume(0.0).unwrap();
        assert_eq!(handle.get_node("volume"), Ok(Node::Double(0.0)));
        assert_eq!(player.volume(), 0.0);
    }

    #[test]
    fn playback_rates_are_clamped_to_mpv_speeds() {
        assert_eq!(playback_rate_to_mpv_speed(0.5), 0.5);
        assert_eq!(playback_rate_to_mpv_speed(64.0), 64.0);
        assert_eq!(playback_rate_to_mpv_speed(0.001), 0.01);
    }

    #[test]
    fn playback_rate_change_does_not_start_libmpv() {
        let player = player();
        player.set_playback_rate(0.5).unwrap();
        assert!(player.handle.get().is_none());
        assert_eq!(player.playback_rate(), 0.5);
    }

    #[test]
    fn playback_rate_requested_before_start_is_applied_to_libmpv() {
        let player = player();
        player.set_playback_rate(0.5).unwrap();
        player.play().unwrap();
        let handle = player.handle.get().unwrap();
        assert_eq!(handle.get_node("speed"), Ok(Node::Double(0.5)));
    }

    #[test]
    fn set_playback_rate_drives_the_libmpv_speed_property() {
        let player = player();
        player.play().unwrap();
        let handle = player.handle.get().unwrap();

        player.set_playback_rate(2.0).unwrap();
        assert_eq!(handle.get_node("speed"), Ok(Node::Double(2.0)));
        assert_eq!(player.playback_rate(), 2.0);

        player.set_playback_rate(0.5).unwrap();
        assert_eq!(handle.get_node("speed"), Ok(Node::Double(0.5)));
        assert_eq!(player.playback_rate(), 0.5);
    }

    #[test]
    fn a_zero_playback_rate_pauses_libmpv_but_not_the_media() {
        let player = player();
        player.play().unwrap();
        let handle = player.handle.get().unwrap();

        player.set_playback_rate(0.0).unwrap();
        assert_eq!(handle.get_node("pause"), Ok(Node::Flag(true)));
        assert!(!player.paused());
        assert_eq!(player.playback_rate(), 0.0);

        player.set_playback_rate(1.0).unwrap();
        assert_eq!(handle.get_node("pause"), Ok(Node::Flag(false)));
        assert!(!player.paused());
    }

    #[test]
    fn a_paused_media_stays_paused_when_its_playback_rate_goes_back_up() {
        let player = player();
        player.play().unwrap();
        player.set_playback_rate(0.0).unwrap();
        player.pause().unwrap();
        assert!(player.paused());

        player.set_playback_rate(1.0).unwrap();
        assert!(player.paused());
    }

    #[test]
    fn playing_at_a_zero_playback_rate_keeps_libmpv_paused() {
        let player = player();
        player.set_playback_rate(0.0).unwrap();
        player.play().unwrap();
        let handle = player.handle.get().unwrap();
        assert_eq!(handle.get_node("pause"), Ok(Node::Flag(true)));
        assert!(!player.paused());

        player.set_playback_rate(1.0).unwrap();
        assert_eq!(handle.get_node("pause"), Ok(Node::Flag(false)));
    }

    #[test]
    fn a_zero_playback_rate_is_not_reported_as_a_pause() {
        let (player, events) = player_with_events();
        load_test_file(&player);
        player.play().unwrap();
        expect_event(&events, "the playing state", |event| {
            matches!(event, PlayerEvent::StateChanged(PlaybackState::Playing))
        });

        player.set_playback_rate(0.0).unwrap();
        let deadline = Instant::now() + Duration::from_millis(500);
        while let Ok(event) =
            events.try_recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            assert!(!matches!(event, PlayerEvent::StateChanged(_)));
        }

        // A pause of the media element is reported, although libmpv was already paused.
        player.pause().unwrap();
        expect_event(&events, "the paused state", |event| {
            matches!(event, PlayerEvent::StateChanged(PlaybackState::Paused))
        });
    }

    #[test]
    fn negative_playback_rates_are_refused() {
        let player = player();
        player.play().unwrap();
        assert!(matches!(
            player.set_playback_rate(-1.0),
            Err(PlayerError::Backend(_))
        ));
        assert_eq!(player.playback_rate(), 1.0);
        let handle = player.handle.get().unwrap();
        assert_eq!(handle.get_node("speed"), Ok(Node::Double(1.0)));
    }

    #[test]
    fn loading_a_file_reports_its_metadata_then_its_state() {
        let (player, events) = player_with_events();
        load_test_file(&player);
        let PlayerEvent::MetadataUpdated(metadata) =
            expect_event(&events, "the metadata", |event| {
                matches!(event, PlayerEvent::MetadataUpdated(_))
            })
        else {
            unreachable!()
        };
        assert!(metadata.duration.is_some());
        assert!(!metadata.is_live);
        assert!(metadata.is_seekable);
        assert_eq!(metadata.audio_tracks.len(), 1);
        assert!(metadata.video_tracks.is_empty());
        expect_event(&events, "the paused state", |event| {
            matches!(event, PlayerEvent::StateChanged(PlaybackState::Paused))
        });
    }

    #[test]
    fn playback_reports_its_state_and_position() {
        let (player, events) = player_with_events();
        load_test_file(&player);
        expect_event(&events, "the metadata", |event| {
            matches!(event, PlayerEvent::MetadataUpdated(_))
        });
        player.play().unwrap();
        expect_event(&events, "the playing state", |event| {
            matches!(event, PlayerEvent::StateChanged(PlaybackState::Playing))
        });
        expect_event(
            &events,
            "the position to advance",
            |event| matches!(event, PlayerEvent::PositionChanged(position) if *position > 0.0),
        );
    }

    #[test]
    fn reaching_the_end_reports_end_of_stream_then_paused() {
        let (player, events) = player_with_events();
        let handle = load_test_file(&player);
        let Ok(Node::Double(duration)) = handle.get_node("duration") else {
            panic!("the test file should have a duration");
        };
        handle
            .command(&["seek", &(duration - 0.2).to_string(), "absolute"])
            .unwrap();
        player.play().unwrap();
        expect_event(&events, "the end of stream", |event| {
            matches!(event, PlayerEvent::EndOfStream)
        });
        // `keep-open=yes` pauses at the end instead of unloading the file.
        expect_event(&events, "the paused state", |event| {
            matches!(event, PlayerEvent::StateChanged(PlaybackState::Paused))
        });
    }

    /// Loops a 50 ms media as Servo does: seek to the start, then play.
    #[test]
    fn a_very_short_media_loops() {
        let (player, events) = player_with_events();
        let data = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(WPT)
                .join(SHORT_AUDIO),
        )
        .unwrap();
        let servo = FakeServo::load(&player, events, data, true);
        player.play().unwrap();
        for lap in 1..=5 {
            servo.expect(&format!("the end of stream {lap}"), |event| {
                matches!(event, PlayerEvent::EndOfStream)
            });
            player.seek(0.0).unwrap();
            servo.expect(&format!("the seek {lap} to the start"), |event| {
                matches!(event, PlayerEvent::SeekDone(_))
            });
            player.play().unwrap();
        }
    }

    #[test]
    fn a_file_that_cannot_be_played_reports_an_error() {
        let (player, events) = player_with_events();
        player
            .handle()
            .unwrap()
            .command(&["loadfile", "/nonexistent/aether-media-mpv-test.mp3"])
            .unwrap();
        expect_event(&events, "the error", |event| {
            matches!(event, PlayerEvent::Error(_))
        });
    }

    #[test]
    fn libmpv_starts_with_the_first_pushed_bytes() {
        let player = player();
        player.set_input_size(1024).unwrap();
        assert!(player.handle.get().is_none());
        player.push_data(test_file()[..1024].to_vec()).unwrap();
        assert!(player.handle.get().is_some());
    }

    #[test]
    fn pushed_media_is_loaded_and_played() {
        let (player, events) = player_with_events();
        push_file(&player, &test_file());
        let PlayerEvent::MetadataUpdated(metadata) =
            expect_event(&events, "the metadata", |event| {
                matches!(event, PlayerEvent::MetadataUpdated(_))
            })
        else {
            unreachable!()
        };
        assert!(metadata.duration.is_some());
        assert_eq!(metadata.audio_tracks.len(), 1);
        player.play().unwrap();
        expect_event(
            &events,
            "the position to advance",
            |event| matches!(event, PlayerEvent::PositionChanged(position) if *position > 0.0),
        );
    }

    #[test]
    fn pushed_media_plays_to_its_end() {
        // Decode as fast as possible instead of in real time.
        let mut options = options();
        options.push(("ao-null-untimed", "yes"));
        let (player, events) = player_with_events_and_options(&options);
        push_file(&player, &test_file());
        let PlayerEvent::MetadataUpdated(metadata) =
            expect_event(&events, "the metadata", |event| {
                matches!(event, PlayerEvent::MetadataUpdated(_))
            })
        else {
            unreachable!()
        };
        let duration = metadata.duration.unwrap().as_secs_f64();
        player.play().unwrap();
        let next = || {
            expect_event(&events, "the end of stream", |event| {
                matches!(
                    event,
                    PlayerEvent::PositionChanged(_) | PlayerEvent::EndOfStream
                )
            })
        };
        let mut position = None;
        while let PlayerEvent::PositionChanged(new_position) = next() {
            position = Some(new_position);
        }
        // Servo only fires `ended` once the position it knows reaches the duration.
        let position = position.expect("a position before the end of stream");
        assert!(
            (position - duration).abs() < 1e-3,
            "the end of stream comes at {position} s, not at the duration ({duration} s)"
        );
    }

    #[test]
    fn a_player_waiting_for_data_is_dropped_without_hanging() {
        let player = player();
        // Not enough for libmpv to open the media: its demuxer waits for more.
        player.push_data(test_file()[..1024].to_vec()).unwrap();
        thread::sleep(Duration::from_millis(200));

        let (dropped, done) = std::sync::mpsc::channel();
        thread::spawn(move || {
            drop(player);
            dropped.send(()).unwrap();
        });
        done.recv_timeout(Duration::from_secs(5))
            .expect("dropping the player should not wait for more data");
    }

    #[test]
    fn water_marks_are_reported_as_player_events() {
        // Unbounded, unlike `new_blocking`: both events are sent before any is received.
        let (events_sender, events) = std::sync::mpsc::channel();
        let sender = GenericCallback::new(move |event| {
            let _ = events_sender.send(event.unwrap());
        })
        .unwrap();
        let notifier = Notifier::new(sender);
        notifier.enough_data();
        notifier.need_data();
        let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(next(), PlayerEvent::EnoughData));
        assert!(matches!(next(), PlayerEvent::NeedData));
    }

    #[test]
    fn seeking_past_the_fetched_data_asks_servo_for_it() {
        let (player, servo) = load_seekable(SeekAnswer::Fetch);
        let handle = player.handle.get().unwrap();
        handle.command(&["seek", "250", "absolute"]).unwrap();
        // 250 s is about 3/4 of the file.
        assert!(servo.expect_seek() > long_test_file().len() as u64 / 2);
        player.play().unwrap();
        wait_until("playback from the new position", || {
            time_pos(handle).is_some_and(|seconds| seconds > 250.0)
        });
    }

    #[test]
    fn a_seek_refused_by_servo_fails_the_media() {
        let (player, servo) = load_seekable(SeekAnswer::Refuse);
        player
            .handle
            .get()
            .unwrap()
            .command(&["seek", "250", "absolute"])
            .unwrap();
        servo.expect_seek();
        servo.expect("the error", |event| matches!(event, PlayerEvent::Error(_)));
    }

    #[test]
    fn a_player_waiting_for_a_seek_is_dropped_without_hanging() {
        let (player, servo) = load_seekable(SeekAnswer::Never);
        player
            .handle
            .get()
            .unwrap()
            .command(&["seek", "250", "absolute"])
            .unwrap();
        servo.expect_seek();

        let (dropped, done) = std::sync::mpsc::channel();
        thread::spawn(move || {
            drop(player);
            dropped.send(()).unwrap();
        });
        done.recv_timeout(Duration::from_secs(5))
            .expect("dropping the player should end the seek");
    }

    #[test]
    fn an_unseekable_stream_never_asks_servo_to_seek() {
        let (player, events) = player_with_events();
        let servo = FakeServo::load(&player, events, long_test_file(), false);
        let handle = player.handle.get().unwrap();
        player.play().unwrap();
        wait_until("playback to advance", || {
            time_pos(handle).is_some_and(|seconds| seconds > 0.5)
        });
        // Neither a seek nor a stop may wait for Servo.
        handle.command(&["seek", "250", "absolute"]).unwrap();
        player.stop().unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while let Ok(event) = servo
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            assert!(!matches!(event, PlayerEvent::SeekData(..)));
        }
    }

    #[test]
    fn stop_rewinds_from_the_cache() {
        let (player, servo) = load_seekable(SeekAnswer::Fetch);
        let handle = player.handle.get().unwrap();
        player.play().unwrap();
        wait_until("playback to advance", || {
            time_pos(handle).is_some_and(|seconds| seconds > 1.0)
        });

        player.stop().unwrap();
        wait_until("the rewind", || {
            time_pos(handle).is_some_and(|seconds| seconds < 0.05)
        });
        // The start of the media is still in libmpv's cache: nothing is fetched again.
        while let Ok(event) = servo.events.recv_timeout(Duration::from_millis(500)) {
            assert!(!matches!(event, PlayerEvent::SeekData(..)));
        }
        player.play().unwrap();
        wait_until("playback to start again", || {
            time_pos(handle).is_some_and(|seconds| seconds > 0.2)
        });
    }

    #[test]
    fn a_loaded_seekable_media_can_be_seeked_whole() {
        let (player, _servo) = load_seekable(SeekAnswer::Fetch);
        assert_eq!(player.seekable(), vec![0.0..300.0]);
    }

    #[test]
    fn nothing_is_buffered_before_libmpv_starts() {
        assert_eq!(player().buffered(), vec![]);
    }

    #[test]
    fn the_cache_of_libmpv_is_buffered() {
        let (player, servo) = load_seekable(SeekAnswer::Fetch);
        let buffered_from = |time: f64| {
            player
                .buffered()
                .iter()
                .any(|range| range.start <= time && time < range.end && range.end <= 300.0)
        };
        wait_until("the start to be buffered", || buffered_from(0.0));

        player.seek(250.0).unwrap();
        servo.expect(
            "the end of the seek",
            |event| matches!(event, PlayerEvent::SeekDone(position) if *position > 0.0),
        );
        wait_until("the new position to be buffered", || buffered_from(250.0));
    }

    #[test]
    fn an_unseekable_media_has_no_seekable_range() {
        let (player, events) = player_with_events();
        push_file(&player, &test_file());
        expect_event(&events, "the metadata", |event| {
            matches!(event, PlayerEvent::MetadataUpdated(_))
        });
        assert!(player.seekable().is_empty());
    }

    #[test]
    fn seeking_without_a_media_fails() {
        assert!(matches!(player().seek(1.0), Err(PlayerError::Backend(_))));
    }

    #[test]
    fn a_media_played_to_its_end_can_be_seeked_back() {
        // What Servo does on `play()` after `ended`: seek to the start, then play.
        let mut options = options();
        options.push(("ao-null-untimed", "yes"));
        let (player, events) = player_with_events_and_options(&options);
        let servo = FakeServo::load(&player, events, test_file(), true);
        player.play().unwrap();
        servo.expect("the end of stream", |event| {
            matches!(event, PlayerEvent::EndOfStream)
        });
        player.seek(0.0).unwrap();
        servo.expect(
            "the seek back to be done",
            |event| matches!(event, PlayerEvent::SeekDone(position) if *position < 0.5),
        );
    }

    #[test]
    fn a_seek_reports_seek_done_at_the_requested_time() {
        let (player, servo) = load_seekable(SeekAnswer::Fetch);
        player.seek(250.0).unwrap();
        // Past what Servo fetched: libmpv needs the data from there first.
        servo.expect_seek();
        servo.expect(
            "the seek to be done",
            |event| matches!(event, PlayerEvent::SeekDone(position) if (position - 250.0).abs() < 0.5),
        );
    }

    #[test]
    fn a_media_larger_than_the_buffers_plays_to_its_end() {
        // 50 minutes, about 48 MB: more than libmpv's cache (32 MiB) and the 8 MB the bridge
        // then holds, past which it asks Servo to stop with `EnoughData`.
        let mut options = options();
        // Decode as fast as possible: the media is long enough for libmpv to report its
        // property changes.
        options.push(("ao-null-untimed", "yes"));
        plays_through_the_water_marks(sine_wav(3000), &options, 1.0, Duration::from_secs(60));
    }

    /// 16 s of a 192 kHz stereo WAV, about 12 MB: more than the 8 MB past which the bridge
    /// sends `EnoughData`, drained 768 kB per second of playback.
    fn high_rate_test_file() -> Vec<u8> {
        sine_wav_with(16, 192_000, 2)
    }

    /// The player options with a small libmpv cache, so that libmpv reads the bridge
    /// soon after `EnoughData` instead of from its cache.
    fn small_cache_options() -> Vec<(&'static str, &'static str)> {
        let mut options = options();
        options.push(("demuxer-max-bytes", "1MiB"));
        options.push(("demuxer-max-back-bytes", "1MiB"));
        options
    }

    /// In real time: a fast playback rate drains the bridge that much faster, and the
    /// fetch must be resumed in time for playback to go on at that rate.
    fn plays_in_time_at(playback_rate: f64) {
        let duration = 16.0 / playback_rate;
        let elapsed = plays_through_the_water_marks(
            high_rate_test_file(),
            &small_cache_options(),
            playback_rate,
            Duration::from_secs_f64(duration + 10.0),
        )
        .as_secs_f64();
        // Not much slower than the media at that rate: the rate is applied, and playback
        // never waited long for data. It ends a bit early, as libmpv reports the end once
        // the audio output buffered the last samples, which holds more media at a fast rate.
        assert!(
            elapsed > duration * 0.25 && elapsed < duration * 1.5 + 2.0,
            "playing 16 s at ×{playback_rate} took {elapsed:.1} s, not about {duration:.1} s"
        );
    }

    #[test]
    fn the_fetch_keeps_up_at_4x() {
        plays_in_time_at(4.0);
    }

    #[test]
    fn the_fetch_keeps_up_at_16x() {
        plays_in_time_at(16.0);
    }

    /// Plays `data` to its end at `playback_rate`, reacting to the bridge's water marks as
    /// Servo does, and checks that the fetch was stopped then resumed. Returns how long
    /// playback took.
    fn plays_through_the_water_marks(
        data: Vec<u8>,
        options: &[(&'static str, &'static str)],
        playback_rate: f64,
        timeout: Duration,
    ) -> Duration {
        let data = Arc::new(data);
        let (player, events) = player_with_events_and_options(options);
        let player = Arc::new(Mutex::new(player));
        let bridge = Arc::downgrade(&player.lock().unwrap().bridge);
        let fetches = Arc::new(AtomicUsize::new(0));
        let resumed = Arc::new(AtomicUsize::new(0));
        let (ended, end) = std::sync::mpsc::channel();

        // Servo's reactions, from htmlmediaelement.rs: `EnoughData` cancels the fetch, a
        // `NeedData` then seeks to the current position, and `SeekData` fetches again from
        // the requested offset. That seek would be served from libmpv's cache, so the fetch
        // would never resume: the player must resume it with `SeekData`.
        thread::spawn({
            // Weak, like Servo's media element: the test must be able to drop the player.
            let player = Arc::downgrade(&player);
            let (data, bridge, fetches, resumed) = (
                data.clone(),
                bridge.clone(),
                fetches.clone(),
                resumed.clone(),
            );
            move || {
                let mut position = 0.0;
                let mut cancelled = false;
                while let Ok(event) = events.recv() {
                    match event {
                        PlayerEvent::PositionChanged(new_position) => position = new_position,
                        PlayerEvent::EnoughData => {
                            fetches.fetch_add(1, Ordering::SeqCst);
                            cancelled = true;
                        },
                        PlayerEvent::NeedData if cancelled => {
                            cancelled = false;
                            let Some(player) = player.upgrade() else {
                                return;
                            };
                            player.lock().unwrap().seek(position).unwrap();
                        },
                        PlayerEvent::SeekData(offset, lock) => {
                            if std::mem::take(&mut cancelled) {
                                resumed.fetch_add(1, Ordering::SeqCst);
                            }
                            lock.unlock(true);
                            let (bridge, data, fetches) =
                                (bridge.clone(), data.clone(), fetches.clone());
                            fetch(bridge, data, offset as usize, fetches, Duration::ZERO);
                        },
                        PlayerEvent::EndOfStream => {
                            let _ = ended.send(());
                        },
                        _ => {},
                    }
                }
            }
        });

        {
            let player = player.lock().unwrap();
            player.set_seekable(true).unwrap();
            player.set_input_size(data.len() as u64).unwrap();
            player.push_data(data[..FIRST_PUSH].to_vec()).unwrap();
            // A fast network: it fills the bridge before libmpv drains it.
            fetch(bridge, data.clone(), FIRST_PUSH, fetches, Duration::ZERO);
            player.set_playback_rate(playback_rate).unwrap();
            player.play().unwrap();
        }
        let start = Instant::now();
        end.recv_timeout(timeout)
            .expect("playback should reach the end of the media");
        let elapsed = start.elapsed();
        assert!(
            resumed.load(Ordering::SeqCst) > 0,
            "the fetch should have been stopped, then resumed"
        );
        elapsed
    }

    /// Where the format tests find their media.
    const WPT: &str = "../../../../tests/wpt/tests/";

    /// The codec of each track of the loaded media, as `(type, codec)`.
    fn track_codecs(handle: &MpvHandle) -> Vec<(String, String)> {
        let Ok(Node::Array(tracks)) = handle.get_node("track-list") else {
            return vec![];
        };
        tracks
            .iter()
            .map(|track| {
                let string = |key| track.get(key).and_then(Node::as_str).unwrap_or_default();
                (string("type").to_owned(), string("codec").to_owned())
            })
            .collect()
    }

    #[derive(Default, MallocSizeOf)]
    struct FrameChecks(Vec<((i32, i32), bool)>);

    impl VideoFrameRenderer for FrameChecks {
        fn render(&mut self, frame: servo_media_player::video::VideoFrame) {
            let opaque = frame.get_data().chunks(4).all(|pixel| pixel[3] == u8::MAX);
            self.0
                .push(((frame.get_width(), frame.get_height()), opaque));
        }
    }

    /// The video track of a media: its codec, then its size.
    struct Video(&'static str, u32, u32);

    /// Plays a media to its end through the path Servo uses: `push_data`, the bridge, then
    /// libmpv, which seeks through `SeekData` when it needs to. Its tracks must be
    /// recognized. A video is decoded and rendered as for a `<video>` element: at least one
    /// frame must come before the end, each opaque and at the size of the video. Frames are
    /// not counted, as libmpv drops late ones (`framedrop=vo`).
    ///
    /// In real time, as a page plays it: with `ao-null-untimed`, libmpv plays a short media
    /// within one iteration of its loop, and reports none of its property changes.
    fn plays_to_its_end(path: &str, audio_codec: Option<&str>, video: Option<Video>) {
        let data = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path))
            .unwrap_or_else(|error| panic!("cannot read {path}: {error}"));
        let frames = Arc::new(Mutex::new(FrameChecks::default()));
        let renderer: Arc<Mutex<dyn VideoFrameRenderer>> = frames.clone();
        let (sender, events) = GenericCallback::new_blocking().unwrap();
        let player = MpvPlayer::new(
            0,
            ClientContextId::build(1, 1),
            Weak::new(),
            Arc::from(options()),
            sender,
            video.as_ref().map(|_| Arc::downgrade(&renderer)),
        );
        let servo = FakeServo::load(&player, events, data, true);

        assert_eq!(
            servo.metadata.audio_tracks.len(),
            usize::from(audio_codec.is_some()),
            "{path}"
        );
        assert_eq!(
            servo.metadata.video_tracks.len(),
            usize::from(video.is_some()),
            "{path}"
        );
        let mut expected: Vec<_> = audio_codec
            .map(|codec| ("audio".to_owned(), codec.to_owned()))
            .into_iter()
            .chain(
                video
                    .as_ref()
                    .map(|Video(codec, ..)| ("video".to_owned(), (*codec).to_owned())),
            )
            .collect();
        let mut codecs = track_codecs(player.handle.get().unwrap());
        codecs.sort();
        expected.sort();
        assert_eq!(codecs, expected, "{path}");

        player.play().unwrap();
        let duration = servo.metadata.duration.expect("a duration");
        next_matching_within(
            duration + Duration::from_secs(5),
            |timeout| servo.events.recv_timeout(timeout).ok(),
            &format!("the end of {path}"),
            |event| matches!(event, PlayerEvent::EndOfStream),
        );

        let Some(Video(_, width, height)) = video else {
            return;
        };
        assert_eq!(
            (servo.metadata.width, servo.metadata.height),
            (width, height),
            "{path}"
        );
        let frames = frames.lock().unwrap();
        assert!(!frames.0.is_empty(), "no frame of {path} before its end");
        let size = (width as i32, height as i32);
        for (index, &(frame_size, opaque)) in frames.0.iter().enumerate() {
            assert_eq!(frame_size, size, "frame {index} of {path}");
            assert!(opaque, "frame {index} of {path} is not opaque");
        }
    }

    #[test]
    fn mp3_plays() {
        plays_to_its_end(&format!("{WPT}media/sine440.mp3"), Some("mp3"), None);
    }

    #[test]
    fn aac_in_mp4_plays() {
        plays_to_its_end(
            &format!("{WPT}media-source/mp4/test-a-128k-44100Hz-1ch.mp4"),
            Some("aac"),
            None,
        );
    }

    #[test]
    fn raw_aac_plays() {
        plays_to_its_end(&format!("{WPT}webcodecs/sfx.adts"), Some("aac"), None);
    }

    #[test]
    fn flac_plays() {
        plays_to_its_end(&format!("{WPT}webcodecs/sfx.flac"), Some("flac"), None);
    }

    #[test]
    fn wav_plays() {
        plays_to_its_end(&format!("{WPT}media/speech.wav"), Some("pcm_s16le"), None);
    }

    #[test]
    fn opus_plays() {
        plays_to_its_end(&format!("{WPT}webcodecs/sfx-opus.ogg"), Some("opus"), None);
    }

    #[test]
    fn ogg_vorbis_plays() {
        plays_to_its_end(&format!("{WPT}media/sound_5.oga"), Some("vorbis"), None);
    }

    #[test]
    fn h264_mp4_plays() {
        plays_to_its_end(
            &format!("{WPT}media/movie_5.mp4"),
            Some("aac"),
            Some(Video("h264", 320, 240)),
        );
    }

    #[test]
    fn mp4_with_its_index_at_the_end_plays() {
        // libmpv must read the index (`moov`) at the end before playing. The file is small
        // enough for libmpv to buffer it whole, so this does not go through `SeekData`.
        plays_to_its_end(
            &format!("{WPT}media/test-1s.mp4"),
            Some("aac"),
            Some(Video("h264", 320, 240)),
        );
    }

    #[test]
    fn vp8_webm_plays() {
        plays_to_its_end(
            &format!("{WPT}media/test-av-384k-44100Hz-1ch-320x240-30fps-10kfr.webm"),
            Some("vorbis"),
            Some(Video("vp8", 320, 240)),
        );
    }

    #[test]
    fn vp9_webm_plays() {
        plays_to_its_end(
            &format!("{WPT}media/A4.webm"),
            Some("opus"),
            Some(Video("vp9", 320, 240)),
        );
    }

    #[test]
    fn av1_mp4_plays() {
        plays_to_its_end(
            &format!("{WPT}speculation-rules/prerender/resources/bear-av1-opus.mp4"),
            Some("opus"),
            Some(Video("av1", 320, 240)),
        );
    }

    /// One-second clips for the formats no media of tests/wpt has, made with FFmpeg 9:
    /// ```sh
    /// ffmpeg -f lavfi -i testsrc=size=160x120:rate=15:duration=1 \
    ///   -f lavfi -i sine=frequency=440:sample_rate=22050:duration=1 \
    ///   -map_metadata -1 -fflags +bitexact -c:v libtheora -q:v 0 -g 15 \
    ///   -c:a libvorbis -ac 1 -q:a 0 theora-vorbis.ogv
    /// ffmpeg -f lavfi -i testsrc=size=160x120:rate=15:duration=1 \
    ///   -f lavfi -i sine=frequency=440:sample_rate=48000:duration=1 \
    ///   -map_metadata -1 -fflags +bitexact -c:v libx264 -preset veryslow -crf 35 \
    ///   -pix_fmt yuv420p -g 15 -c:a libopus -ac 1 -b:a 16k h264-opus.mkv
    /// ```
    const FIXTURES: &str = "tests/media/";

    #[test]
    fn theora_ogg_plays() {
        plays_to_its_end(
            &format!("{FIXTURES}theora-vorbis.ogv"),
            Some("vorbis"),
            Some(Video("theora", 160, 120)),
        );
    }

    #[test]
    fn h264_matroska_plays() {
        plays_to_its_end(
            &format!("{FIXTURES}h264-opus.mkv"),
            Some("opus"),
            Some(Video("h264", 160, 120)),
        );
    }

    #[test]
    fn hevc_mp4_plays() {
        // Some FFmpeg builds have no HEVC decoder, e.g. Fedora's ffmpeg-free.
        let hevc = crate::capabilities::Capabilities::probe()
            .unwrap()
            .can_play_type("video/mp4; codecs=\"hvc1\"");
        if hevc != servo_media::SupportsMediaType::Probably {
            println!("Skipped: the linked FFmpeg cannot decode HEVC");
            return;
        }
        plays_to_its_end(
            &format!("{WPT}webcodecs/h265.mp4"),
            None,
            Some(Video("hevc", 320, 240)),
        );
    }

    #[test]
    fn libmpv_failures_are_reported_as_backend_errors() {
        let player = player_with(&[("not-an-option", "1")]);
        let Err(PlayerError::Backend(message)) = player.play() else {
            panic!("play() should fail when libmpv cannot be created");
        };
        assert!(message.starts_with("MPV backend: mpv_set_option_string(not-an-option=1)"));
    }
}
