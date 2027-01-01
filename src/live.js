// Runs before the scripts of a page on the player's stage. Half the steps of a 60 Hz screen are enough, and
// cost half. While nobody looks, or when nobody has told the page what it hears for a while because the
// player is gone, it rests.
(() => {
  const next = window.requestAnimationFrame.bind(window), hear = window.__hear;
  let due = new Map(), id = 0, last = 0, heard = performance.now(), resting = false, paused = [];
  window.requestAnimationFrame = (f) => (due.set(++id, f), id);
  window.cancelAnimationFrame = (i) => due.delete(i);
  const tick = (now) => {
    if (resting) return;
    if (now - heard > 5000) return window.__rest(true);
    next(tick);
    if (now - last < 30) return;
    last = now;
    const all = due;
    due = new Map();
    for (const f of all.values()) try { f(now); } catch (e) { console.error(e); }
  };
  window.__rest = (on) => {
    if (on === resting) return;
    resting = on;
    heard = performance.now();
    if (on) {
      paused = document.getAnimations().filter((a) => a.playState === 'running');
      paused.forEach((a) => a.pause());
    } else {
      paused.forEach((a) => a.play());
      next(tick);
    }
  };
  window.__hear = (levels) => { window.__rest(false); heard = performance.now(); hear(levels); };
  next(tick);
})();
