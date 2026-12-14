/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Renders the video of a player's libmpv instance in memory, frame after frame, and
//! hands the frames to its media element.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};

use log::warn;
use malloc_size_of_derive::MallocSizeOf;
use servo_base::generic_channel::GenericCallback;
use servo_media_player::PlayerEvent;
use servo_media_player::video::{Buffer, VideoFrame, VideoFrameData, VideoFrameRenderer};

use crate::handle::{MpvError, MpvHandle, RenderContext};

/// The display size of the video, written by the thread that reads mpv's events and read
/// by the render thread, which may not read mpv's properties itself (render.h).
#[derive(Default)]
pub(crate) struct VideoSize(AtomicU64);

impl VideoSize {
    pub(crate) fn set(&self, width: u32, height: u32) {
        self.0.store(
            (u64::from(width) << 32) | u64::from(height),
            Ordering::Release,
        );
    }

    /// `None` until mpv knows the size of the video.
    pub(crate) fn get(&self) -> Option<(u32, u32)> {
        let size = self.0.load(Ordering::Acquire);
        let (width, height) = ((size >> 32) as u32, size as u32);
        (width != 0 && height != 0).then_some((width, height))
    }
}

/// Wakes the render thread up. Never blocks, as libmpv's update callback must not: the
/// channel holds at most one wake-up, so those that come before the thread waits again
/// count as one.
fn wake(sender: &SyncSender<()>) {
    let _ = sender.try_send(());
}

/// A thread that renders the video of a libmpv instance and hands the frames to the media
/// element. Stopped and joined on drop.
pub(crate) struct RenderThread {
    wake: SyncSender<()>,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RenderThread {
    /// Creates the render context of `handle`, which must happen before the media is
    /// loaded, and starts rendering at the size found in `size`.
    pub(crate) fn spawn(
        handle: Arc<MpvHandle>,
        size: Arc<VideoSize>,
        renderer: Weak<Mutex<dyn VideoFrameRenderer>>,
        sender: GenericCallback<PlayerEvent>,
    ) -> Result<RenderThread, MpvError> {
        let (wake_sender, woken) = mpsc::sync_channel(1);
        // libmpv calls the update callback right away, before the thread exists: the
        // channel keeps that wake-up for it.
        let context = RenderContext::new(handle, {
            let wake_sender = wake_sender.clone();
            move || wake(&wake_sender)
        })?;
        let stopping = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("MpvRender".to_owned())
            .spawn({
                let stopping = stopping.clone();
                move || render_frames(context, &woken, &stopping, &size, &renderer, &sender)
            })
            .expect("Thread spawning failed");
        Ok(RenderThread {
            wake: wake_sender,
            stopping,
            thread: Some(thread),
        })
    }

    /// Wakes the render thread up, e.g. so that it renders at a new size.
    pub(crate) fn waker(&self) -> impl Fn() + Send + Sync + 'static {
        let sender = self.wake.clone();
        move || wake(&sender)
    }
}

impl Drop for RenderThread {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        wake(&self.wake);
        if let Some(thread) = self.thread.take() &&
            thread.join().is_err()
        {
            warn!("MPV backend: the render thread panicked");
        }
    }
}

/// The pixels of a frame, in BGRA as Servo expects them.
#[derive(MallocSizeOf)]
struct FrameBuffer(
    #[ignore_malloc_size_of = "Measured by Servo through the data of the frame"] Arc<Vec<u8>>,
);

impl Buffer for FrameBuffer {
    fn to_vec(&self) -> Option<VideoFrameData> {
        Some(VideoFrameData::Raw(self.0.clone()))
    }
}

/// The largest side of a frame: libmpv's display size can grow up to `INT_MAX` with the
/// pixel aspect ratio, while WebRender caps its textures at 16384.
const MAX_FRAME_SIDE: u32 = 16384;

/// Servo and WebRender each hold the frame shown: a third buffer is free for the next one.
const POOLED_BUFFERS: usize = 3;

/// libswscale writes up to 32 bytes past the last line when it converts without scaling a
/// line that is not a multiple of 64 bytes (`sws-fast`, FFmpeg 9).
const OVERRUN: usize = 64;

/// Reuses the pixel buffers of frames once nothing holds them: a 1080p frame is 8 MB.
#[derive(Default)]
struct BufferPool(Vec<Arc<Vec<u8>>>);

fn render_padded<E>(
    pixels: &mut Vec<u8>,
    len: usize,
    render: impl FnOnce(&mut [u8]) -> Result<(), E>,
) -> Result<(), E> {
    pixels.resize(len + OVERRUN, 0);
    let rendered = render(pixels);
    pixels.truncate(len);
    rendered
}

fn new_buffer(len: usize) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(len + OVERRUN);
    pixels.resize(len, 0);
    pixels
}

impl BufferPool {
    /// Renders a frame of `len` bytes into a free buffer, which may hold an older frame.
    fn render<E>(
        &mut self,
        len: usize,
        render: impl FnOnce(&mut [u8]) -> Result<(), E>,
    ) -> Result<Arc<Vec<u8>>, E> {
        // The video changed size.
        self.0.retain(|buffer| buffer.len() == len);
        let index = match self
            .0
            .iter_mut()
            .position(|buffer| Arc::get_mut(buffer).is_some())
        {
            Some(index) => index,
            None if self.0.len() < POOLED_BUFFERS => {
                self.0.push(Arc::new(new_buffer(len)));
                self.0.len() - 1
            },
            // All of them are held: allocate one outside of the pool.
            None => {
                let mut pixels = new_buffer(len);
                render_padded(&mut pixels, len, render)?;
                return Ok(Arc::new(pixels));
            },
        };
        let buffer = &mut self.0[index];
        let pixels = Arc::get_mut(buffer).expect("Nothing else holds this buffer");
        render_padded(pixels, len, render)?;
        Ok(buffer.clone())
    }
}

fn render_frames(
    mut context: RenderContext,
    woken: &Receiver<()>,
    stopping: &AtomicBool,
    size: &VideoSize,
    renderer: &Weak<Mutex<dyn VideoFrameRenderer>>,
    sender: &GenericCallback<PlayerEvent>,
) {
    // A frame mpv announced while the size was still unknown is rendered once it is.
    let mut frame_due = false;
    let mut rendered_size = None;
    let mut buffers = BufferPool::default();
    // The thread keeps a sender, in its render context's update callback: `recv` only
    // returns once woken up.
    while woken.recv().is_ok() && !stopping.load(Ordering::Acquire) {
        frame_due |= context.update();
        let Some((width, height)) = size.get() else {
            continue;
        };
        // When the size changes, the current frame is rendered again at the new size.
        if !frame_due && rendered_size.is_none_or(|rendered| rendered == (width, height)) {
            continue;
        }
        if width > MAX_FRAME_SIDE || height > MAX_FRAME_SIDE {
            warn!("MPV backend: cannot render video frames of {width}x{height}");
            continue;
        }
        let len = width as usize * height as usize * 4;
        let rendered = buffers.render(len, |pixels| {
            // Blocks until the frame is due, which keeps the video in sync with the audio.
            // libmpv overwrites the older frame entirely (render.h).
            context.render_bgr0(width, height, pixels)?;
            // libmpv leaves the fourth byte of each bgr0 pixel unspecified, while Servo
            // reads it as alpha.
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel[3] = u8::MAX;
            }
            Ok::<_, MpvError>(())
        });
        let pixels = match rendered {
            Ok(pixels) => pixels,
            Err(error) => {
                warn!("MPV backend: cannot render a video frame: {error}");
                continue;
            },
        };
        frame_due = false;
        rendered_size = Some((width, height));

        // The media element is gone, and with it the need for frames.
        let Some(renderer) = renderer.upgrade() else {
            return;
        };
        let Some(frame) =
            VideoFrame::new(width as i32, height as i32, Arc::new(FrameBuffer(pixels)))
        else {
            continue;
        };
        // Never held while calling into libmpv: render.h forbids the render thread to wait
        // for a thread that may be calling into libmpv, as Servo's script thread does.
        match renderer.lock() {
            Ok(mut renderer) => renderer.render(frame),
            Err(_) => {
                warn!("MPV backend: the video renderer is poisoned, rendering stops");
                return;
            },
        }
        let _ = sender.send(PlayerEvent::VideoFrameUpdated);
    }
}

#[cfg(all(test, has_libmpv))]
mod tests {
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn video_sizes_are_unknown_until_set() {
        let size = VideoSize::default();
        assert_eq!(size.get(), None);
        size.set(1920, 1080);
        assert_eq!(size.get(), Some((1920, 1080)));
        size.set(u32::MAX, 1);
        assert_eq!(size.get(), Some((u32::MAX, 1)));
        size.set(0, 1080);
        assert_eq!(size.get(), None);
    }

    #[test]
    fn wake_ups_before_a_wait_count_as_one() {
        let (sender, woken) = mpsc::sync_channel(1);
        wake(&sender);
        wake(&sender);
        assert!(woken.try_recv().is_ok());
        assert!(woken.try_recv().is_err());
    }

    /// Keeps the frames it is given.
    #[derive(Default, MallocSizeOf)]
    struct Frames(Vec<VideoFrame>);

    impl VideoFrameRenderer for Frames {
        fn render(&mut self, frame: VideoFrame) {
            self.0.push(frame);
        }
    }

    /// The render context keeps the instance alive.
    struct Rendering {
        size: Arc<VideoSize>,
        frames: Arc<Mutex<Frames>>,
        events: mpsc::Receiver<PlayerEvent>,
        thread: RenderThread,
    }

    /// Renders the 2×2 green video, at a size that is not known yet.
    fn render_green_video() -> Rendering {
        let frames = Arc::new(Mutex::new(Frames::default()));
        let (size, events, thread) = render_video("2x2-green.webm", frames.clone());
        Rendering {
            size,
            frames,
            events,
            thread,
        }
    }

    /// Renders `name` into `renderer`, at a size that is not known yet.
    fn render_video(
        name: &str,
        renderer: Arc<Mutex<dyn VideoFrameRenderer>>,
    ) -> (Arc<VideoSize>, mpsc::Receiver<PlayerEvent>, RenderThread) {
        render_video_with(video_handle(), name, renderer)
    }

    fn render_video_with(
        handle: Arc<MpvHandle>,
        name: &str,
        renderer: Arc<Mutex<dyn VideoFrameRenderer>>,
    ) -> (Arc<VideoSize>, mpsc::Receiver<PlayerEvent>, RenderThread) {
        let size = Arc::new(VideoSize::default());
        let (sender, events) = event_sender();
        let thread = RenderThread::spawn(
            handle.clone(),
            size.clone(),
            Arc::downgrade(&renderer),
            sender,
        )
        .unwrap();
        load_video(&handle, name);
        (size, events, thread)
    }

    fn video_handle() -> Arc<MpvHandle> {
        Arc::new(MpvHandle::new(&[("ao", "null"), ("vo", "libmpv"), ("keep-open", "yes")]).unwrap())
    }

    fn load_video(handle: &MpvHandle, name: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../tests/wpt/tests/media")
            .join(name);
        handle
            .command(&["loadfile", path.to_str().unwrap()])
            .unwrap();
    }

    /// Like Servo's, this callback never blocks the render thread, unlike the bounded
    /// channel of `GenericCallback::new_blocking`.
    fn event_sender() -> (GenericCallback<PlayerEvent>, mpsc::Receiver<PlayerEvent>) {
        let (sender, events) = mpsc::channel();
        let callback = GenericCallback::new(move |event| {
            if let Ok(event) = event {
                let _ = sender.send(event);
            }
        })
        .unwrap();
        (callback, events)
    }

    fn frame_updated(events: &mpsc::Receiver<PlayerEvent>, timeout: Duration) -> bool {
        matches!(
            events.recv_timeout(timeout),
            Ok(PlayerEvent::VideoFrameUpdated)
        )
    }

    #[test]
    fn frames_too_large_for_webrender_are_not_rendered() {
        let rendering = render_green_video();
        rendering.size.set(MAX_FRAME_SIDE + 1, 2);
        rendering.thread.waker()();
        assert!(!frame_updated(
            &rendering.events,
            Duration::from_millis(500)
        ));

        rendering.size.set(MAX_FRAME_SIDE, 2);
        rendering.thread.waker()();
        assert!(frame_updated(&rendering.events, Duration::from_secs(5)));
    }

    #[test]
    fn frames_are_rendered_once_the_size_is_known() {
        let rendering = render_green_video();
        // The video gets decoded, but nothing is rendered without a size.
        thread::sleep(Duration::from_millis(500));
        assert!(rendering.frames.lock().unwrap().0.is_empty());

        rendering.size.set(2, 2);
        rendering.thread.waker()();
        assert!(frame_updated(&rendering.events, Duration::from_secs(5)));

        let frames = rendering.frames.lock().unwrap();
        let frame = &frames.0[0];
        assert_eq!((frame.get_width(), frame.get_height()), (2, 2));
        for pixel in frame.get_data().chunks(4) {
            let [blue, green, red, alpha] = pixel else {
                unreachable!()
            };
            assert!(
                *green > 100 && *blue < 40 && *red < 40 && *alpha == u8::MAX,
                "{pixel:?} is not opaque green"
            );
        }
    }

    #[test]
    fn a_new_size_renders_the_current_frame_again() {
        let rendering = render_green_video();
        rendering.size.set(2, 2);
        rendering.thread.waker()();
        assert!(frame_updated(&rendering.events, Duration::from_secs(5)));

        rendering.size.set(4, 4);
        rendering.thread.waker()();
        // A frame rendered at the old size may still be announced first.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let timeout = deadline.saturating_duration_since(Instant::now());
            assert!(
                frame_updated(&rendering.events, timeout),
                "no frame at the new size"
            );
            let frames = rendering.frames.lock().unwrap();
            let last = frames.0.last().unwrap();
            if (last.get_width(), last.get_height()) == (4, 4) {
                break;
            }
        }
    }

    #[test]
    fn stopping_the_render_thread_does_not_block() {
        let rendering = render_green_video();
        rendering.size.set(2, 2);
        rendering.thread.waker()();
        assert!(frame_updated(&rendering.events, Duration::from_secs(5)));

        let (stopped, done) = mpsc::channel();
        thread::spawn(move || {
            drop(rendering);
            let _ = stopped.send(());
        });
        assert!(
            done.recv_timeout(Duration::from_secs(5)).is_ok(),
            "the render thread did not stop"
        );
    }

    fn fill(pool: &mut BufferPool, len: usize, byte: u8) -> Arc<Vec<u8>> {
        pool.render(len, |pixels| {
            pixels.fill(byte);
            Ok::<_, ()>(())
        })
        .unwrap()
    }

    #[test]
    fn free_buffers_are_reused() {
        let mut pool = BufferPool::default();
        let first = fill(&mut pool, 16, 1);
        let address = Arc::as_ptr(&first);
        drop(first);
        let second = fill(&mut pool, 16, 2);
        assert_eq!(Arc::as_ptr(&second), address);
        assert_eq!(*second, vec![2; 16]);
    }

    #[test]
    fn held_buffers_are_not_reused() {
        let mut pool = BufferPool::default();
        let held: Vec<_> = (0..POOLED_BUFFERS as u8)
            .map(|byte| fill(&mut pool, 16, byte))
            .collect();
        let extra = fill(&mut pool, 16, 9);
        assert!(held.iter().all(|buffer| !Arc::ptr_eq(buffer, &extra)));
        assert_eq!(pool.0.len(), POOLED_BUFFERS);
        for (byte, buffer) in held.iter().enumerate() {
            assert_eq!(
                **buffer,
                vec![byte as u8; 16],
                "a held buffer was overwritten"
            );
        }

        let mut pooled: Vec<_> = held.iter().map(Arc::as_ptr).collect();
        drop(held);
        drop(extra);
        let refilled: Vec<_> = (0..POOLED_BUFFERS)
            .map(|_| fill(&mut pool, 16, 0))
            .collect();
        let mut reused: Vec<_> = refilled.iter().map(Arc::as_ptr).collect();
        pooled.sort();
        reused.sort();
        assert_eq!(reused, pooled);
    }

    #[test]
    fn a_new_size_empties_the_pool() {
        let mut pool = BufferPool::default();
        let small = fill(&mut pool, 16, 1);
        drop(fill(&mut pool, 16, 1));
        let large = fill(&mut pool, 64, 2);
        assert_eq!(large.len(), 64);
        assert_eq!(pool.0.len(), 1);
        // A frame still shown keeps its buffer.
        assert_eq!(*small, vec![1; 16]);
    }

    #[test]
    fn libmpv_can_write_32_bytes_past_a_frame() {
        let mut pool = BufferPool::default();
        // Held, so that the last frame does not fit in the pool.
        let frames: Vec<_> = (0..POOLED_BUFFERS + 1)
            .map(|_| {
                pool.render(16, |pixels| {
                    pixels[16..48].fill(1);
                    Ok::<_, ()>(())
                })
                .unwrap()
            })
            .collect();
        assert_eq!(pool.0.len(), POOLED_BUFFERS);
        assert!(frames.iter().all(|frame| frame.len() == 16));
    }

    #[test]
    fn a_failed_render_leaves_its_buffer_free() {
        let mut pool = BufferPool::default();
        assert!(pool.render(16, |_| Err(())).is_err());
        drop(fill(&mut pool, 16, 1));
        assert_eq!(pool.0.len(), 1);
    }

    #[test]
    fn a_reused_buffer_only_holds_the_new_frame() {
        let handle = video_handle();
        let mut context = RenderContext::new(handle.clone(), || {}).unwrap();
        load_video(&handle, "2x2-green.webm");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !context.update() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a video frame"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let mut pool = BufferPool::default();
        drop(fill(&mut pool, 16, 0xff));
        let frame = pool
            .render(16, |pixels| context.render_bgr0(2, 2, pixels))
            .unwrap();
        for pixel in frame.as_chunks::<4>().0 {
            let [blue, green, red, _] = *pixel;
            assert!(
                green > 100 && blue < 40 && red < 40,
                "{pixel:?} is not green"
            );
        }
    }

    /// Keeps only the last frame, as Servo does.
    #[derive(Default, MallocSizeOf)]
    struct LastFrame {
        frame: Option<VideoFrame>,
        frames: usize,
        buffers: Vec<usize>,
    }

    impl VideoFrameRenderer for LastFrame {
        fn render(&mut self, frame: VideoFrame) {
            let buffer = Arc::as_ptr(&frame.get_data()) as usize;
            if !self.buffers.contains(&buffer) {
                self.buffers.push(buffer);
            }
            self.frames += 1;
            self.frame = Some(frame);
        }
    }

    #[test]
    fn a_playing_video_reuses_its_buffers() {
        let last_frame = Arc::new(Mutex::new(LastFrame::default()));
        let (size, events, _thread) = render_video("movie_300.webm", last_frame.clone());
        size.set(64, 48);
        let deadline = Instant::now() + Duration::from_secs(10);
        while last_frame.lock().unwrap().frames < 30 {
            let timeout = deadline.saturating_duration_since(Instant::now());
            assert!(frame_updated(&events, timeout), "the video stopped");
        }
        let buffers = last_frame.lock().unwrap().buffers.len();
        assert!(
            buffers <= POOLED_BUFFERS,
            "30 frames took {buffers} buffers"
        );
    }

    #[test]
    fn frames_of_a_width_libswscale_overruns_are_rendered() {
        let mut options = vec![("ao", "null"), ("vo", "libmpv"), ("keep-open", "yes")];
        options.extend(
            crate::PLAYER_OPTIONS
                .iter()
                .filter(|(name, _)| name.starts_with("sws-")),
        );
        let handle = Arc::new(MpvHandle::new(&options).unwrap());
        let last_frame = Arc::new(Mutex::new(LastFrame::default()));
        let (size, events, _thread) = render_video_with(
            handle,
            "400x300-red-resize-200x150-green.webm",
            last_frame.clone(),
        );
        // 200 pixels are 800 bytes, 32 more than a multiple of 64. The video is red, then green
        // at 200x150: libswscale only overruns once it no longer scales.
        size.set(200, 150);
        let mut green_frames = 0;
        while green_frames < 50 {
            assert!(
                frame_updated(&events, Duration::from_secs(5)),
                "the video stopped"
            );
            let last_frame = last_frame.lock().unwrap();
            let [_, green, red, _] = last_frame.frame.as_ref().unwrap().get_data()[..4] else {
                unreachable!()
            };
            if green > red {
                green_frames += 1;
            }
        }
    }
}
