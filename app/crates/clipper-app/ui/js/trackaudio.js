import { trackUrl } from './util.js';

const NAMES = ['game', 'chat', 'mic'];

/**
 * Plays a clip's audio tracks separately, on one Web Audio clock, so each can be muted live.
 * The video element stays the clock for everything else: the tracks start at its position
 * whenever it starts playing or seeks, and stop when it pauses. When the tracks cannot be
 * loaded or the browser will not play audio on its own, `active` stays false and the video
 * keeps playing its own mixed sound.
 */
export function createTrackAudio(video, onActive = () => {}) {
  let ctx = null;
  let master = null;
  const gains = {};
  const mutes = { game: false, chat: false, mic: false };
  let buffers = null;
  let sources = [];
  let active = false;
  let masterMuted = false;
  // True while tracks are being fetched: the video stays quiet so the mix is not heard first.
  let pending = false;
  let loading = 0; // bumped on every load and release, so a late decode is dropped

  function setActive(on) {
    if (active === on) return;
    active = on;
    onActive(on);
  }

  function ensureContext() {
    if (ctx) return;
    ctx = new AudioContext({ latencyHint: 'interactive' });
    master = ctx.createGain();
    master.gain.value = masterMuted ? 0 : 1;
    master.connect(ctx.destination);
    for (const n of NAMES) {
      gains[n] = ctx.createGain();
      gains[n].gain.value = mutes[n] ? 0 : 1;
      gains[n].connect(master);
    }
  }

  function stop() {
    for (const s of sources) { try { s.stop(); } catch { /* already stopped */ } s.disconnect(); }
    sources = [];
  }

  async function start() {
    stop();
    if (!active || !buffers || video.paused) return;
    const t = loading;
    try { await ctx.resume(); } catch { /* checked below */ }
    // Playing sound needs the page to have been interacted with; if not, the video's own
    // audio is the fallback rather than silence.
    if (t !== loading) return;
    if (ctx.state !== 'running') { setActive(false); return; }
    if (video.paused) return;
    sources = NAMES.map((n) => {
      const s = ctx.createBufferSource();
      s.buffer = buffers[n];
      s.connect(gains[n]);
      s.start(0, Math.min(video.currentTime, Math.max(0, buffers[n].duration - 0.001)));
      return s;
    });
  }

  async function load(clip) {
    release();
    const mine = loading;
    pending = true;
    onActive(active);
    try {
      ensureContext();
      const got = await Promise.all(NAMES.map(async (n) => {
        const r = await fetch(trackUrl(clip, n));
        if (!r.ok) throw new Error(`${n}: ${r.status}`);
        return ctx.decodeAudioData(await r.arrayBuffer());
      }));
      if (mine !== loading) return;
      buffers = Object.fromEntries(NAMES.map((n, i) => [n, got[i]]));
      setActive(true);
      start();
    } catch (e) {
      if (mine === loading) console.warn('per-track audio unavailable:', e);
    } finally {
      if (mine === loading) {
        pending = false;
        onActive(active);
      }
    }
  }

  function release() {
    loading++;
    stop();
    buffers = null;
    pending = false;
    setActive(false);
  }

  // The video decides when sound plays.
  video.addEventListener('playing', start);
  video.addEventListener('seeked', start);
  for (const ev of ['pause', 'seeking', 'waiting', 'ended']) video.addEventListener(ev, stop);

  return {
    load,
    release,
    get active() { return active; },
    get pending() { return pending; },
    setMuted(name, muted) {
      mutes[name] = muted;
      if (gains[name]) gains[name].gain.value = muted ? 0 : 1;
    },
    /** The preview volume button: silences everything without touching the track mutes. */
    setMaster(muted) {
      if (master) master.gain.value = muted ? 0 : 1;
      masterMuted = muted;
    },
  };
}
