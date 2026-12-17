// YouTube's video ads come in the same answer as the video, so blocking requests alone
// can't stop them. This runs on YouTube before its own scripts and takes the ad parts out
// of that answer, the way uBlock Origin's json-prune does. Ads that still get through are
// skipped and muted, and the boxes ads leave in the page are hidden.
(() => {
  if (!/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname)) return;
  if (window.__oxideYouTube) return;
  window.__oxideYouTube = true;

  const AD_KEYS = ["adPlacements", "playerAds", "adSlots", "adBreakHeartbeatParams"];
  const clean = (value) => {
    try {
      const prune = (o) => {
        if (!o || typeof o !== "object") return;
        for (const key of AD_KEYS) if (key in o) delete o[key];
        if (o.playerResponse && typeof o.playerResponse === "object") prune(o.playerResponse);
      };
      if (Array.isArray(value)) value.forEach(prune);
      else prune(value);
    } catch (e) {}
    return value;
  };

  // The player's first answer is written into the page as ytInitialPlayerResponse.
  let initial;
  try {
    Object.defineProperty(window, "ytInitialPlayerResponse", {
      configurable: true,
      get() { return initial; },
      set(value) { initial = clean(value); },
    });
  } catch (e) {}

  // Later answers (the next video) are read with JSON.parse or Response.json.
  try {
    JSON.parse = new Proxy(JSON.parse, {
      apply(target, self, args) { return clean(Reflect.apply(target, self, args)); },
    });
    const json = Response.prototype.json;
    Response.prototype.json = new Proxy(json, {
      apply(target, self, args) { return Reflect.apply(target, self, args).then(clean); },
    });
  } catch (e) {}

  // Hide ad boxes, so the page closes up around them.
  const css = `#masthead-ad, #player-ads, ytd-ad-slot-renderer, ytd-in-feed-ad-layout-renderer,
ytd-banner-promo-renderer, ytd-statement-banner-renderer, ytd-display-ad-renderer,
ytd-promoted-sparkles-web-renderer, ytd-promoted-video-renderer, ytd-companion-slot-renderer,
ytd-action-companion-ad-renderer, ytd-player-legacy-desktop-watch-ads-renderer,
ytd-search-pyv-renderer, ytd-merch-shelf-renderer, ad-slot-renderer, ytm-promoted-sparkles-web-renderer,
ytm-companion-ad-renderer, .ytp-ad-overlay-container, .ytp-ad-overlay-slot, .ytp-featured-product,
ytd-rich-item-renderer:has(ytd-ad-slot-renderer), ytd-rich-section-renderer:has(ytd-statement-banner-renderer),
ytd-engagement-panel-section-list-renderer[target-id="engagement-panel-ads"],
tp-yt-paper-dialog:has(ytd-enforcement-message-view-model), ytd-enforcement-message-view-model,
body:has(ytd-enforcement-message-view-model) tp-yt-iron-overlay-backdrop
{ display: none !important; }`;
  const addStyle = () => {
    const style = document.createElement("style");
    style.id = "oxide-yt-style";
    style.textContent = css;
    (document.head || document.documentElement).appendChild(style);
  };
  if (document.documentElement) addStyle();
  else new MutationObserver((_, o) => {
    if (document.documentElement) { o.disconnect(); addStyle(); }
  }).observe(document, { childList: true });

  // An ad that still plays: mute it, jump to its end and press Skip. Only watches the
  // player's class, so it costs nothing while no ad shows.
  let skipping = false, wasMuted = false, player = null;
  const check = () => {
    if (!player) return;
    const video = player.querySelector("video");
    if (player.classList.contains("ad-showing")) {
      if (video) {
        if (!skipping) { wasMuted = video.muted; skipping = true; }
        video.muted = true;
        if (isFinite(video.duration) && video.duration > 0) video.currentTime = video.duration;
      }
      const skip = document.querySelector(".ytp-skip-ad-button, .ytp-ad-skip-button, .ytp-ad-skip-button-modern");
      if (skip) skip.click();
    } else if (skipping) {
      skipping = false;
      if (video) video.muted = wasMuted;
    }
  };
  const watch = () => {
    const found = document.getElementById("movie_player");
    if (!found || found === player) return !!found;
    player = found;
    new MutationObserver(check).observe(player, { attributes: true, attributeFilter: ["class"] });
    check();
    return true;
  };
  const finder = new MutationObserver(() => { if (watch()) finder.disconnect(); });
  const start = () => { if (!watch()) finder.observe(document.documentElement, { childList: true, subtree: true }); };
  if (document.documentElement) start();
  else document.addEventListener("DOMContentLoaded", start, { once: true });
  // YouTube is one page; a new player can appear after moving between videos.
  window.addEventListener("yt-navigate-finish", () => { if (!watch()) start(); });
})();
