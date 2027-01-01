// Runs before the page's own scripts.
(() => {
  const call = (f, ...a) => { try { f(...a); } catch (e) { console.error(e); } };
  window.alert = window.confirm = window.prompt = () => null;
  // the parts of Wallpaper Engine's interface for web wallpapers that mean something here
  let listener;
  window.wallpaperRegisterAudioListener = (f) => { listener = f; };
  for (const what of ['Status', 'Properties', 'Thumbnail', 'Playback', 'Timeline']) window[`wallpaperRegisterMedia${what}Listener`] = () => {};
  window.wallpaperRequestRandomFileForProperty = () => {};
  window.__hear = (levels) => { if (listener) call(listener, levels); };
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
})();
