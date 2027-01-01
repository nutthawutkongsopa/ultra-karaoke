// Runs before the page's own scripts. The page's clock stands still until `__step(ms)` moves it, so
// every frame of the video shows the page at exactly its own time, however long the picture takes.
(() => {
  let now = 0, id = 0, timers = new Map(), frames = new Map();
  const born = new Map(), start = Date.now(), RealDate = Date;
  window.Date = class extends RealDate {
    constructor(...a) { a.length ? super(...a) : super(start + now); }
    static now() { return start + now; }
  };
  performance.now = () => now;
  window.alert = window.confirm = window.prompt = () => null;
  const timer = (every) => (f, ms, ...args) => {
    if (typeof f !== 'function') { const code = f; f = () => (0, eval)(code); }
    ms = Math.max(+ms || 0, every ? 1 : 0);
    timers.set(++id, { f, args, at: now + ms, every: every && ms });
    return id;
  };
  window.setTimeout = timer(false);
  window.setInterval = timer(true);
  window.clearTimeout = window.clearInterval = (i) => timers.delete(i);
  window.requestAnimationFrame = (f) => (frames.set(++id, f), id);
  window.cancelAnimationFrame = (i) => frames.delete(i);
  const call = (f, ...a) => { try { f(...a); } catch (e) { console.error(e); } };

  // the parts of Wallpaper Engine's interface for web wallpapers that mean something in a video
  let listener;
  window.wallpaperRegisterAudioListener = (f) => { listener = f; };
  for (const what of ['Status', 'Properties', 'Thumbnail', 'Playback', 'Timeline']) window[`wallpaperRegisterMedia${what}Listener`] = () => {};
  window.wallpaperRequestRandomFileForProperty = () => {};
  window.__listens = () => typeof listener === 'function';
  window.__properties = (user) => {
    // darker where the words are; the upper part keeps its light
    const shade = document.createElement('div');
    shade.style.cssText = 'all:initial;position:fixed;inset:0;z-index:2147483647;pointer-events:none;background:linear-gradient(#0000001a 30%,#00000073 58%,#00000080)';
    document.documentElement.append(shade);
    const p = window.wallpaperPropertyListener;
    if (p?.applyGeneralProperties) call(() => p.applyGeneralProperties({ fps: 30 }));
    if (p?.applyUserProperties) call(() => p.applyUserProperties(user));
  };

  window.__step = async (to, levels) => {
    for (let n = 0; n < 10000; n++) {
      let next;
      for (const [i, t] of timers) if (t.at <= to && (!next || t.at < next[1].at)) next = [i, t];
      if (!next) break;
      const [i, t] = next;
      now = Math.max(now, t.at);
      if (t.every) t.at += t.every; else timers.delete(i);
      call(t.f, ...t.args);
      await null;
    }
    now = to;
    if (levels && __listens()) call(listener, levels);
    const due = frames;
    frames = new Map();
    for (const f of due.values()) call(f, now);
    // CSS animations, transitions and element.animate()
    for (const a of document.getAnimations()) {
      if (!born.has(a)) { born.set(a, now); a.pause(); }
      const at = (now - born.get(a)) * a.playbackRate;
      if (at >= a.effect.getComputedTiming().endTime) { born.delete(a); a.finish(); } else a.currentTime = at;
    }
    for (const s of document.querySelectorAll('svg')) { s.pauseAnimations(); s.setCurrentTime(now / 1000); }
    await Promise.all([...document.querySelectorAll('video')].map((v) => new Promise((ok) => {
      if (!(v.duration > 0)) return ok();
      v.pause();
      v.onseeked = v.onerror = ok;
      v.currentTime = (now / 1000) % v.duration;
    })));
  };
})();
