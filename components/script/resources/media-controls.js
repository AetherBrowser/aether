/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

(() => {
  "use strict";

  // States.
  const BUFFERING = "buffering";
  const ENDED = "ended";
  const ERRORED = "errored";
  const PAUSED = "paused";
  const PLAYING = "playing";

  // State transitions.
  const TRANSITIONS = {
    buffer: {
      paused: BUFFERING
    },
    end: {
      playing: ENDED,
      paused: ENDED
    },
    error: {
      buffering: ERRORED,
      playing: ERRORED,
      paused: ERRORED
    },
    pause: {
      buffering: PAUSED,
      playing: PAUSED,
      // https://html.spec.whatwg.org/multipage/#playing-the-media-resource
      // > It is possible for a media element to have both ended playback
      // > and paused for user interaction at the same time.
      ended: ENDED,
    },
    play: {
      buffering: PLAYING,
      ended: PLAYING,
      paused: PLAYING
    }
  };

  function generateMarkup(isAudioOnly) {
    return `
      <button id="play-pause-button" class="button playPauseButton" paused="true"></button>
      ${isAudioOnly ? "" : '<button id="stop-button" class="button stopButton" aria-label="Stop"></button>'}
      <div id="scrubber-stack" class="scrubberStack">
        <div class="progressStack">
          <progress id="buffer-bar" class="bufferBar" value="0" max="100"></progress>
          <progress id="progress-bar" class="progressBar" value="0" max="100"></progress>
        </div>
        <input type="range" id="scrubber" class="scrubber" value="0" min="0" max="0" step="any" aria-label="Seek" disabled>
      </div>
      <span id="position-duration-box" class="positionDurationBox">
        <span id="position-text">#1</span>
        <span id="duration" class="duration"> / #2</span>
      </span>
      <button id="mute-button" class="button muteButton"></button>
      <input type="range" id="volume-level" class="volumeLevel" value="100" min="0" max="100" step="1">
      <select id="playback-rate" class="playbackRate" aria-label="Playback speed" title="Playback speed">
        ${PLAYBACK_RATES.map(rate => `<option value="${rate}">${rate}×</option>`).join("")}
      </select>
      ${isAudioOnly ? "" : '<button id="fullscreen-switch" class="button fullscreenSwitch"></button>'}
    `;
  }

  // While the scrubber is dragged, the media seeks at most this often.
  const SCRUB_SEEK_INTERVAL_MS = 250;
  const SCRUB_KEY_STEP_SECONDS = 5;
  const PLAYBACK_RATES = [0.5, 1, 1.25, 1.5, 2];

  function camelCase(str) {
    const rdashes = /-(.)/g;
    return str.replace(rdashes, (str, p1) => {
      return p1.toUpperCase();
    });
  }

  function formatTime(time, showHours = false) {
    // Format the duration as "h:mm:ss" or "m:ss"
    time = Math.round(time / 1000);

    const hours = Math.floor(time / 3600);
    const mins = Math.floor((time % 3600) / 60);
    const secs = Math.floor(time % 60);

    const formattedHours =
      hours || showHours ? `${hours.toString().padStart(2, "0")}:` : "";

    return `${formattedHours}${mins
      .toString()
      .padStart(2, "0")}:${secs.toString().padStart(2, "0")}`;
  }

  class MediaControls {
    constructor() {
      this.nonce = Date.now();
      // Get the instance of the shadow root where these controls live.
      this.controls = document.servoGetMediaControls("@@@id@@@");
      // Get the instance of the host of these controls.
      this.media = this.controls.host;

      this.mutationObserver = new MutationObserver((mutations) => {
        for (const mutation of mutations) {
          // Here we handle the `controls` attribute removal.
          if (mutation.type === "attributes") {
            if (this.media.hasAttribute('controls')) {
              this.initializeDom();
            } else {
              this.cleanupDom();
            }
            return;
          }
          // Here we handle element removal from DOM.
          if (mutation.type === "childList") {
            for (const node of mutation.removedNodes) {
              if (node === this.media) {
                this.cleanupDom();
                this.cleanupCompleteControls();
                return;
              }
            }
          }
        }
      });
      this.mutationObserver.observe(this.media, {
        attributeFilter: ["controls"]
      });
      if (this.media.parentNode) {
        this.mutationObserver.observe(this.media.parentNode, {
          childList: true
        });
      }

      this.isAudioOnly = this.media.localName == "audio";

      // We also render the shadowtree for cues, which means that the
      // controls scripts run, but we don't want to show anything.
      // The above mutation observer then ensures that the controls do
      // render if at a later stage these controls should be shown.
      if (this.media.hasAttribute('controls')) {
        this.initializeDom();
      }
    }

    initializeDom() {
      // Do not reinitialize twice
      if (this.root) {
        return;
      }

      // Create root element and load markup.
      this.root = document.createElement("div");
      this.root.classList.add("controls-container");
      this.root.innerHTML = generateMarkup(this.isAudioOnly);
      this.controls.firstChild.appendChild(this.root);


      const elementNames = [
        "play-pause-button",
        "buffer-bar",
        "progress-bar",
        "scrubber",
        "position-duration-box",
        "position-text",
        "duration",
        "mute-button",
        "volume-level",
        "playback-rate"
      ];
      // Audio controls are narrower: only videos have a stop button.
      if (!this.isAudioOnly) {
        elementNames.push("stop-button", "fullscreen-switch");
      }

      // Import elements.
      this.elements = {};
      elementNames.forEach(id => {
        this.elements[camelCase(id)] = this.controls.getElementById(id);
      });

      // Init position duration box.
      const positionTextNode = this.elements.positionText;
      const durationSpan = this.elements.duration;
      const durationFormat = durationSpan.textContent;
      const positionFormat = positionTextNode.textContent;

      durationSpan.setAttribute("role", "none");

      Object.defineProperties(this.elements.positionDurationBox, {
        durationSpan: {
          value: durationSpan
        },
        position: {
          get: () => {
            return positionTextNode.textContent;
          },
          set: v => {
            positionTextNode.textContent = positionFormat.replace("#1", v);
          }
        },
        duration: {
          get: () => {
            return durationSpan.textContent;
          },
          set: v => {
            durationSpan.textContent = v ? durationFormat.replace("#2", v) : "";
          }
        },
        show: {
          value: (currentTime, duration) => {
            const self = this.elements.positionDurationBox;
            if (self.position != currentTime) {
              self.position = currentTime;
            }
            if (self.duration != duration) {
              self.duration = duration;
            }
          }
        }
      });

      // Add event listeners.
      this.mediaEvents = [
        "play",
        "pause",
        "ended",
        "volumechange",
        "loadeddata",
        "loadstart",
        "timeupdate",
        "progress",
        "playing",
        "waiting",
        "canplay",
        "canplaythrough",
        "seeking",
        "seeked",
        "emptied",
        "loadedmetadata",
        "durationchange",
        "error",
        "suspend",
        "fullscreenchange",
        "ratechange"
      ];
      this.mediaEvents.forEach(event => {
        this.media.addEventListener(event, this);
      });

      this.controlEvents = [
        { el: this.elements.playPauseButton, type: "click" },
        { el: this.elements.muteButton, type: "click" },
        { el: this.elements.scrubber, type: "input" },
        { el: this.elements.scrubber, type: "change" },
        { el: this.elements.scrubber, type: "pointerup" },
        { el: this.elements.scrubber, type: "pointercancel" },
        { el: this.elements.scrubber, type: "keydown" },
        { el: this.elements.volumeLevel, type: "input" },
        { el: this.elements.playbackRate, type: "change" }
      ];
      // Set by the first move of the scrubber, not when it is grabbed.
      this.scrubbing = false;
      this.lastScrubSeek = 0;
      if (!this.isAudioOnly) {
        this.controlEvents.push(
          { el: this.elements.stopButton, type: "click" },
          { el: this.elements.fullscreenSwitch, type: "click" }
        );
      }

      this.controlEvents.forEach(({ el, type }) => {
        el.addEventListener(type, this);
      });

      // Create state transitions.
      //
      // It exposes one method per transition. i.e. this.pause(), this.play(), etc.
      // For each transition, we check that the transition is possible and call
      // the `onStateChange` handler.
      for (let name in TRANSITIONS) {
        if (!TRANSITIONS.hasOwnProperty(name)) {
          continue;
        }
        this[name] = () => {
          const from = this.state;

          // Checks if the transition is valid in the current state.
          if (!TRANSITIONS[name][from]) {
            const error = `Transition "${name}" invalid for the current state "${from}"`;
            console.error(error);
            throw new Error(error);
          }

          const to = TRANSITIONS[name][from];

          if (from == to) {
            return;
          }

          // Transition to the next state.
          this.state = to;
          this.onStateChange();
        };
      }

      // Set initial state.
      this.state = this.media.paused ? PAUSED : PLAYING;
      this.onStateChange();
    }

    cleanupDom() {
      if (!this.root) {
        return;
      }
      this.mediaEvents.forEach(event => {
        this.media.removeEventListener(event, this);
      });
      this.controlEvents.forEach(({ el, type }) => {
        el.removeEventListener(type, this);
      });
      this.root.remove();
      this.root = null;
    }

    cleanupCompleteControls() {
      this.mutationObserver.disconnect();
      this.mutationObserver = null;
      this.scrubbing = false;
      this.media = null;
      this.controls = null;
    }

    // State change handler
    onStateChange() {
      this.render();
    }

    render() {
      // Error
      if (this.state == ERRORED) {
        // XXX render errored state
        return;
      }

      // Play button: show the play icon when paused or ended, the pause icon
      // otherwise
      const paused = this.state == PAUSED || this.state == ENDED;
      if (paused) {
        this.elements.playPauseButton.setAttribute("paused", "");
      } else {
        this.elements.playPauseButton.removeAttribute("paused");
      }

      // Buffered and Playing progress
      const duration = this.media.duration;
      // In seconds: a percent is too coarse on a long media.
      const seekable = Number.isFinite(duration) && duration > 0;
      const scrubber = this.elements.scrubber;
      if (scrubber.disabled == seekable) {
        scrubber.disabled = !seekable;
      }
      const scrubberMax = seekable ? duration : 0;
      if (Number(scrubber.max) != scrubberMax) {
        scrubber.max = scrubberMax;
      }
      // While dragged, the scrubber must not be moved by timeupdate.
      const currentTime = this.scrubbing
        ? Number(scrubber.value)
        : this.media.currentTime;
      if (!this.scrubbing) {
        scrubber.value = seekable ? currentTime : 0;
      }
      const positionPercent = seekable ? (currentTime / duration) * 100 : 0;
      this.elements.progressBar.value = Number.isFinite(positionPercent)
        ? positionPercent
        : 0;

      let bufferedEnd = 0;
      if (this.media.buffered && this.media.buffered.length > 0) {
        // Only use the last buffered range.
        bufferedEnd = this.media.buffered.end(this.media.buffered.length - 1);
      }
      const bufferedPercent = duration ? (bufferedEnd / duration) * 100 : 0;
      this.elements.bufferBar.value = Number.isFinite(bufferedPercent)
        ? bufferedPercent
        : 0;

      // Current time and duration.
      let currentTimeText = formatTime(0);
      let durationText = formatTime(0);
      if (Number.isFinite(currentTime) && Number.isFinite(duration)) {
        const showHours = duration >= 3600;
        currentTimeText = formatTime(currentTime * 1000, showHours);
        durationText = formatTime(duration * 1000, showHours);
      } else if (Number.isFinite(currentTime) && duration == Infinity) {
        currentTimeText = formatTime(currentTime * 1000);
        durationText = "";
      }
      this.elements.positionDurationBox.show(currentTimeText, durationText);
      const muted = this.media.muted || this.media.volume == 0;
      if (muted) {
        this.elements.muteButton.setAttribute("muted","");
      } else {
        this.elements.muteButton.removeAttribute("muted");
      }

      if (!this.isAudioOnly) {
        this.elements.fullscreenSwitch.toggleAttribute(
          "fullscreen-active",
          this.isFullscreen()
        );
      }

      // Volume slider.
      const volumeLevelValue = this.media.muted
        ? 0
        : Math.round(this.media.volume * 100);
      if (this.elements.volumeLevel.value != volumeLevelValue) {
        this.elements.volumeLevel.value = volumeLevelValue;
      }

      this.renderPlaybackRate();
    }

    // A rate set by a script that is not one of the offered ones gets its own option,
    // removed once it is not used.
    renderPlaybackRate() {
      const select = this.elements.playbackRate;
      const rate = String(this.media.playbackRate);
      let custom = select.querySelector("option.custom");
      if (PLAYBACK_RATES.map(String).includes(rate)) {
        if (custom) {
          custom.remove();
        }
      } else {
        if (!custom) {
          custom = document.createElement("option");
          custom.className = "custom";
          select.appendChild(custom);
        }
        custom.value = rate;
        custom.textContent = `${rate}×`;
      }
      if (select.value != rate) {
        select.value = rate;
      }
    }

    handleEvent(event) {
      if (!event.isTrusted) {
        console.warn(`Drop untrusted event ${event.type}`);
        return;
      }

      if (this.mediaEvents.includes(event.type)) {
        this.onMediaEvent(event);
      } else {
        this.onControlEvent(event);
      }
    }

    onControlEvent(event) {
      switch (event.type) {
        case "click":
          switch (event.currentTarget) {
            case this.elements.playPauseButton:
              this.playOrPause();
              break;
            case this.elements.stopButton:
              this.stopPlayback();
              break;
            case this.elements.muteButton:
              this.toggleMuted();
              break;
            case this.elements.fullscreenSwitch:
              this.toggleFullscreen();
              break;
          }
          break;
        case "input":
          switch (event.currentTarget) {
            case this.elements.scrubber:
              this.scrub();
              break;
            case this.elements.volumeLevel:
              this.changeVolume();
              break;
          }
          break;
        case "change":
          switch (event.currentTarget) {
            case this.elements.scrubber:
              this.endScrub();
              break;
            case this.elements.playbackRate:
              this.changePlaybackRate();
              break;
          }
          break;
        // No `change` comes when the thumb is released unmoved or the drag is cancelled.
        // The range handles the pointer after this listener, hence the timeout.
        case "pointerup":
        case "pointercancel":
          setTimeout(() => this.endScrub(), 0);
          break;
        case "keydown":
          this.scrubWithKey(event);
          break;
        default:
          throw new Error(`Unknown event ${event.type}`);
      }
    }

    // HTMLMediaElement event handler
    onMediaEvent(event) {
      switch (event.type) {
        case "ended":
          this.end();
          break;
        case "play":
        case "pause":
          // Transition to PLAYING or PAUSED state.
          this[event.type]();
          break;
        case "volumechange":
        case "timeupdate":
        case "resize":
        case "loadeddata":
        case "loadedmetadata":
        case "durationchange":
        case "progress":
        case "playing":
        case "suspend":
        case "fullscreenchange":
        case "ratechange":
        case "seeked":
          this.render();
          break;
      }
    }

    /* Media actions */

    playOrPause() {
      switch (this.state) {
        case PLAYING:
          this.media.pause();
          break;
        case BUFFERING:
        case ENDED:
        case PAUSED:
          this.media.play();
          break;
        default:
          throw new Error(`Invalid state ${this.state}`);
      }
    }

    // Not named stop(): every state transition becomes a method of the same name.
    stopPlayback() {
      this.scrubbing = false;
      this.media.pause();
      this.media.currentTime = 0;
    }

    scrub() {
      this.scrubbing = true;
      const now = performance.now();
      if (now - this.lastScrubSeek >= SCRUB_SEEK_INTERVAL_MS) {
        this.lastScrubSeek = now;
        this.media.fastSeek(Number(this.elements.scrubber.value));
      }
      this.render();
    }

    endScrub() {
      if (!this.scrubbing) {
        return;
      }
      this.scrubbing = false;
      this.media.currentTime = Number(this.elements.scrubber.value);
    }

    // The range input does not handle keys itself.
    scrubWithKey(event) {
      const duration = this.media.duration;
      if (!Number.isFinite(duration) || duration <= 0) {
        return;
      }
      let time;
      switch (event.key) {
        case "ArrowLeft":
        case "ArrowDown":
          time = this.media.currentTime - SCRUB_KEY_STEP_SECONDS;
          break;
        case "ArrowRight":
        case "ArrowUp":
          time = this.media.currentTime + SCRUB_KEY_STEP_SECONDS;
          break;
        case "Home":
          time = 0;
          break;
        case "End":
          time = duration;
          break;
        default:
          return;
      }
      event.preventDefault();
      this.media.currentTime = Math.min(Math.max(time, 0), duration);
    }

    toggleMuted() {
      this.media.muted = !this.media.muted;
    }

    // The icon follows `fullscreenchange`, which also comes when Escape or the page leaves
    // fullscreen.
    // In a shadow tree, `document.fullscreenElement` is the shadow host, not the media.
    isFullscreen() {
      return this.media.getRootNode().fullscreenElement === this.media;
    }

    toggleFullscreen() {
      const request = this.isFullscreen()
        ? document.exitFullscreen()
        : this.media.requestFullscreen();
      request.catch(error => console.warn(`Fullscreen failed: ${error.message}`));
    }

    changePlaybackRate() {
      const rate = parseFloat(this.elements.playbackRate.value);
      if (!isNaN(rate)) {
        this.media.playbackRate = rate;
      }
    }

    changeVolume() {
      const volume = parseInt(this.elements.volumeLevel.value);
      if (!isNaN(volume)) {
        this.media.volume = volume / 100;
      }
    }
  }

  new MediaControls();
})();
