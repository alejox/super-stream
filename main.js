// Idioma (español o inglés), cabecera, enlace de descarga a la última versión
// publicada, cinta de texto y animaciones al hacer scroll.

const REPO = "alejox/super-stream";
const root = document.documentElement;

// El HTML viene en español; esto es el inglés.
const EN = {
  skip: "Skip to content",
  navLabel: "Sections",
  navFeatures: "Features",
  navCanvases: "Canvases",
  navPerf: "Performance",
  navOrigin: "Origin",
  navMarket: "Marketplace",
  mkKicker: "Marketplace",
  teaserTitle: "Scenes and alerts in one click.",
  teaserLead: "A catalog of overlays made for Super Stream that also works in OBS and Streamlabs: every pack is a web page and the catalog a public JSON. Open it from the + menu in Sources, pick the scene and it lands fitted to the canvas.",
  teaserCta: "Browse the marketplace",
  teaserFormat: "Publish a pack",
  mkTitle: "Overlays ready for your stream.",
  mkLead: "Scenes, alerts and full packs. In Super Stream they are added in one click from the + menu in Sources; in OBS or Streamlabs Desktop, paste the URL as a browser source. One catalog for all of them.",
  how1t: "Pick a pack.",
  how1: "Each scene is a page with its parameters: your channel, a title, the minutes for the countdown.",
  how2t: "In Super Stream, one click.",
  how2: "Sources → + → Overlay marketplace. Or copy the URL and add it as a browser source in OBS.",
  how3t: "Tweak and go live.",
  how3: "Change ?canal= to your channel. Alert packs install from their zip in StreamElements or Streamlabs.",
  packsTitle: "Packs",
  filterLabel: "Filter by kind",
  kindAll: "All",
  loading: "Loading the catalog…",
  noteKicker: "Compatibility",
  noteTitle: "One pack, every program.",
  noteLead: "The catalog is a public JSON and every pack is a web page: it works in any program with a browser source. In Super Stream a browser source's audio does not go out on the stream, and WebKit does not play WebM VP9 with transparency: for video with alpha, HEVC in .mov. Everything else works as is.",
  noteFormat: "Catalog format",
  notePublish: "Publish a pack",
  footPacks: "Packs",
  language: "Language",
  downloadShort: "Download",
  destinations: "Destinations",
  live: "Live",
  eyebrow: "Native for macOS · Apple Silicon · Open source",
  title1: "One stream.",
  title2: "Every screen.",
  lead: "Stream to YouTube, Twitch, Kick, TikTok, Instagram and X at the same time from a native app that is light and fast. One hardware encode; your Mac barely notices.",
  download: "Download for macOS",
  source: "View the code",
  version: "Version",
  requires: "macOS 14+ · Apple Silicon",
  windows: "Windows: in progress",
  free: "Free · GPL-3.0",
  t1: "Multistream",
  t2: "Horizontal + vertical at once",
  t3: "Twitch and YouTube chat in one panel",
  t4: "Camera background without a green screen",
  t5: "MP4 recording with no second encode",
  t6: "No Electron · no Chromium · no ffmpeg",
  shotAlt: "Super Stream with a horizontal and a vertical canvas, streaming to YouTube, Twitch, Kick and TikTok",
  shotCaption: "Two canvases, four destinations, one button.",
  featuresKicker: "What it does",
  featuresTitle: "Everything you need to go live. Nothing to slow you down.",
  f1t: "Real multistream",
  f1: "Encoded once and sent to every destination at the same time: YouTube, Twitch, Kick, Instagram, TikTok, X or any RTMP server. If one drops, it reconnects on its own and the rest keep going.",
  f2t: "Horizontal and vertical",
  f2: "A second 9:16 canvas with its own layout for TikTok, Reels and Shorts, streaming at the same time.",
  f3t: "Twitch and YouTube built in",
  f3: "Sign in and the key sets itself. Both chats in one panel; title and category without leaving the app.",
  f4t: "Chat on screen",
  f4: "Show the latest messages on the stream, or highlight one with its author's photo in a click.",
  f5t: "No green screen",
  f5: "Removes the camera background on the Neural Engine. No cloth, no CPU.",
  f6t: "Recordings that survive a crash",
  f6: "MP4 straight from the stream, no second encode. The file opens even if the Mac shuts down halfway. Adaptive bitrate when your upload struggles, and cameras, mics and captures that recover on their own.",
  canvasKicker: "Two canvases",
  canvasTitle: "16:9 for the desktop. 9:16 for the phone. At the same time.",
  canvasLead: "Each canvas has its own position, crop and visibility for every source, and is encoded separately. Instagram and TikTok pick the vertical one on their own.",
  perfKicker: "Light by design",
  perfTitle: "Video never touches the CPU.",
  perfLead: "Capture, compositing (Metal), preview and hardware encoding (VideoToolbox) share the same GPU buffers. When nothing on screen changes, nothing is redrawn.",
  memory: "Memory",
  gpu: "GPU time",
  threads: "Threads",
  method: "Measured with the Midulive engine on an M4 Max: 4K screen, 4K camera, mic and a web overlay, H.264 1080p30 at 6000 kbps to a local server, average of 60 seconds.",
  originKicker: "Where it comes from",
  originTitle: "Based on Midulive, by midudev.",
  originLead: "Super Stream is a derivative work of Midulive, the native OBS alternative written in Rust by Miguel Ángel Durán. Same engine, GPL-3.0 license and attribution terms; its own name, icon, theme and interface. It is not the official Midulive and is not endorsed by its author.",
  termsLink: "Additional terms",
  projectBy: "a project by",
  guide: "Guide",
  releases: "Releases",
  sourceCode: "Source code",
  licenseLink: "License",
  trademarksLink: "Trademarks",
  thirdParty: "Third-party licenses",
  basedOn: "Based on Midulive by midudev",
  license: "Free software under the GPL-3.0.",
  thanks: "Thanks to midudev and to OBS Studio for paving the way.",
  trademarks: "Platform logos are trademarks of their owners.",
};

// El español se guarda al cargar para poder volver a él.
const ES = {};
const ES_ALT = {};
const ES_LABEL = {};
for (const el of document.querySelectorAll("[data-i18n]")) ES[el.dataset.i18n] ??= el.textContent;
for (const el of document.querySelectorAll("[data-i18n-alt]")) ES_ALT[el.dataset.i18nAlt] = el.alt;
for (const el of document.querySelectorAll("[data-i18n-label]")) ES_LABEL[el.dataset.i18nLabel] = el.getAttribute("aria-label");
const ES_TITLE = document.title;
const langButtons = document.querySelectorAll(".lang-switch button");

function setLanguage(lang) {
  const en = lang === "en";
  root.lang = lang;
  root.dataset.lang = lang;
  document.title = en ? root.dataset.titleEn || "Super Stream — One stream. Every screen." : ES_TITLE;
  for (const el of document.querySelectorAll("[data-i18n]")) {
    el.textContent = (en && EN[el.dataset.i18n]) || ES[el.dataset.i18n];
  }
  for (const el of document.querySelectorAll("[data-i18n-alt]")) {
    el.alt = (en && EN[el.dataset.i18nAlt]) || ES_ALT[el.dataset.i18nAlt];
  }
  for (const el of document.querySelectorAll("[data-i18n-label]")) {
    el.setAttribute("aria-label", (en && EN[el.dataset.i18nLabel]) || ES_LABEL[el.dataset.i18nLabel]);
  }
  for (const button of langButtons) button.setAttribute("aria-pressed", String(button.dataset.lang === lang));
  document.dispatchEvent(new Event("langchange"));
}

// El script del <head> ya eligió el idioma y, si es inglés, ocultó la página.
setLanguage(root.dataset.lang === "en" ? "en" : "es");
root.classList.remove("i18n-pending");

for (const button of langButtons) {
  button.addEventListener("click", () => {
    try {
      localStorage.setItem("lang", button.dataset.lang);
    } catch {}
    setLanguage(button.dataset.lang);
  });
}

// La cabecera es transparente sobre la portada y se vuelve cristal al bajar.
const header = document.querySelector("[data-top]");
const updateHeader = () => header.classList.toggle("scrolled", scrollY > 8);
addEventListener("scroll", updateHeader, { passive: true });
updateHeader();

// La cinta se duplica para que el bucle no tenga costura.
const ticker = document.querySelector("[data-ticker]");
if (ticker) ticker.append(...[...ticker.children].map((el) => el.cloneNode(true)));

// Enlace directo al zip de la última versión y su número. Si GitHub no
// responde, se quedan los enlaces a la página de la última release.
fetch(`https://api.github.com/repos/${REPO}/releases/latest`, { headers: { Accept: "application/vnd.github+json" } })
  .then((res) => (res.ok ? res.json() : Promise.reject(res.status)))
  .then((release) => {
    const zip = release.assets.find((a) => a.name.endsWith("-macos-arm64.zip"));
    if (zip) for (const a of document.querySelectorAll("[data-download]")) a.href = zip.browser_download_url;
    document.querySelector("[data-version]").textContent = release.tag_name.replace(/^v/, "");
  })
  .catch(() => {});

// Animaciones al hacer scroll: cada bloque entra una sola vez.
const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
document.querySelectorAll("[data-reveal-children] > *").forEach((el, i) => el.style.setProperty("--delay", `${(i % 3) * 110}ms`));
document.querySelectorAll(".metrics .metric").forEach((metric, row) => metric.style.setProperty("--row", row));

const targets = document.querySelectorAll("[data-reveal], [data-reveal-children] > *");
if (reduced || !("IntersectionObserver" in window)) {
  targets.forEach((el) => el.classList.add("in"));
} else {
  const observer = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        entry.target.classList.add("in");
        observer.unobserve(entry.target);
      }
    },
    { rootMargin: "0px 0px -12% 0px", threshold: 0.15 },
  );
  targets.forEach((el) => observer.observe(el));
}
