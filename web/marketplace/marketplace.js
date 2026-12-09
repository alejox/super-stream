// Pinta catalog.json: tarjetas por pack, filtro por tipo, copia de la URL de
// cada escena para pegarla como fuente de navegador. Los textos del catálogo
// vienen en español; los de la interfaz cambian con el idioma de la web.

{
const CATALOG = "catalog.json";
const root = document.documentElement;
const list = document.querySelector("[data-packs]");
const state = document.querySelector("[data-state]");
const count = document.querySelector("[data-count]");
const filters = document.querySelector("[data-filters]");

const T = {
  es: {
    kinds: { scenes: "Escenas", alerts: "Alertas", chat: "Chat", pack: "Pack" },
    works: { superstream: "Super Stream", obs: "OBS", "streamlabs-desktop": "Streamlabs Desktop", streamelements: "StreamElements", streamlabs: "Streamlabs" },
    by: "por",
    sources: "Escenas del pack",
    copy: "Copiar URL",
    copied: "Copiada",
    open: "Abrir",
    download: "Descargar zip",
    page: "Ver página",
    inApp: "En Super Stream: Fuentes → + → Marketplace de overlays",
    zipOnly: "Se instala desde el zip (StreamElements / Streamlabs) y se añade por su URL como fuente de navegador.",
    worksWith: "Funciona en",
    failed: "No se pudo cargar el catálogo.",
    empty: "No hay packs de ese tipo.",
    packs: (n) => `${n} packs`,
  },
  en: {
    kinds: { scenes: "Scenes", alerts: "Alerts", chat: "Chat", pack: "Pack" },
    works: { superstream: "Super Stream", obs: "OBS", "streamlabs-desktop": "Streamlabs Desktop", streamelements: "StreamElements", streamlabs: "Streamlabs" },
    by: "by",
    sources: "Scenes in this pack",
    copy: "Copy URL",
    copied: "Copied",
    open: "Open",
    download: "Download zip",
    page: "View page",
    inApp: "In Super Stream: Sources → + → Overlay marketplace",
    zipOnly: "Installs from the zip (StreamElements / Streamlabs); then add its URL as a browser source.",
    worksWith: "Works in",
    failed: "The catalog could not be loaded.",
    empty: "No packs of that kind.",
    packs: (n) => `${n} packs`,
  },
};

let catalog = null;
let kind = "";
const t = () => T[root.dataset.lang === "en" ? "en" : "es"];

// URL absoluta de una entrada del catálogo. Las relativas van contra `base`
// (la URL pública, la que se copia para pegar en OBS); las imágenes se cargan
// desde esta misma carpeta, así la página funciona también en local o en un
// espejo.
function resolve(url, { local = false } = {}) {
  if (!url || url.includes("://")) return url || "";
  const here = new URL(".", location.href).href;
  const base = ((local ? "" : catalog.base) || here).replace(/\/$/, "");
  return `${base}/${url.replace(/^\//, "")}`;
}

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") node.className = v;
    else if (k.startsWith("on")) node.addEventListener(k.slice(2), v);
    else if (v !== null && v !== undefined && v !== false) node.setAttribute(k, v === true ? "" : v);
  }
  node.append(...children.filter((c) => c !== null && c !== undefined && c !== false));
  return node;
}

async function copy(url, button) {
  const s = t();
  try {
    await navigator.clipboard.writeText(url);
  } catch {
    const input = el("input", { value: url });
    document.body.append(input);
    input.select();
    document.execCommand("copy");
    input.remove();
  }
  const label = button.textContent;
  button.textContent = s.copied;
  button.classList.add("done");
  setTimeout(() => {
    button.textContent = label;
    button.classList.remove("done");
  }, 1400);
}

function card(pack, i) {
  const s = t();
  const vertical = pack.height > pack.width;
  const preview = resolve(pack.preview, { local: true });
  const gallery = [pack.preview, ...(pack.gallery || [])].filter(Boolean).map((u) => resolve(u, { local: true }));
  const kindLabel = s.kinds[pack.kind] || "Overlay";

  const media = el(
    "a",
    { class: `pack-media${vertical ? " vertical" : ""}`, href: preview || null, target: "_blank", rel: "noopener", "aria-label": pack.name },
    preview && el("img", { src: preview, alt: "", loading: i < 2 ? "eager" : "lazy", decoding: "async" }),
    el("span", { class: "pack-kind" }, kindLabel),
    el("span", { class: "pack-size" }, `${pack.width}×${pack.height} · ${pack.fps} fps`),
  );
  if (gallery.length > 1) {
    // Al pasar el ratón la preview va rotando por la galería.
    let ix = 0;
    let timer = null;
    const img = media.querySelector("img");
    media.addEventListener("mouseenter", () => {
      timer = setInterval(() => {
        ix = (ix + 1) % gallery.length;
        img.src = gallery[ix];
      }, 900);
    });
    media.addEventListener("mouseleave", () => {
      clearInterval(timer);
      ix = 0;
      img.src = gallery[0];
    });
  }

  const sources = (pack.sources || []).length
    ? el(
        "div",
        { class: "pack-sources" },
        el("p", { class: "pack-sources-title" }, s.sources),
        el(
          "ul",
          {},
          ...pack.sources.map((src) => {
            const url = resolve(src.url);
            return el(
              "li",
              {},
              el("span", { class: "src-name" }, src.name),
              el("a", { class: "src-open", href: url, target: "_blank", rel: "noopener" }, s.open),
              el("button", { type: "button", class: "src-copy", onclick: (e) => copy(url, e.currentTarget) }, s.copy),
            );
          }),
        ),
        el("p", { class: "pack-inapp" }, s.inApp),
      )
    : el("p", { class: "pack-zip" }, s.zipOnly);

  const works = (pack.works_with || []).length
    ? el("p", { class: "pack-works" }, el("span", {}, `${s.worksWith} `), ...pack.works_with.map((w) => el("span", { class: `works ${w}` }, s.works[w] || w)))
    : null;

  const actions = el(
    "div",
    { class: "pack-actions" },
    pack.download && el("a", { class: "btn-dl", href: pack.download }, s.download),
    pack.page && el("a", { class: "btn-page", href: pack.page, target: "_blank", rel: "noopener" }, s.page),
  );

  return el(
    "li",
    { class: "pack", "data-kind": pack.kind || "", style: `--delay:${(i % 2) * 110}ms` },
    media,
    el(
      "div",
      { class: "pack-body" },
      el("h3", {}, pack.name),
      pack.author && el("p", { class: "pack-author" }, `${s.by} ${pack.author}`),
      el("p", { class: "pack-desc" }, pack.description || ""),
      sources,
      works,
      actions,
    ),
  );
}

function render() {
  const s = t();
  if (!catalog) return;
  const packs = catalog.packs.filter((p) => !kind || p.kind === kind);
  list.replaceChildren(...packs.map(card));
  count.textContent = s.packs(catalog.packs.length);
  state.hidden = packs.length > 0;
  state.textContent = packs.length ? "" : s.empty;
  for (const button of filters.querySelectorAll("button")) {
    const k = button.dataset.kind;
    button.classList.toggle("on", k === kind);
    if (k) button.textContent = s.kinds[k] || k;
  }
  requestAnimationFrame(() => list.querySelectorAll(".pack").forEach((p) => p.classList.add("in")));
}

function buildFilters() {
  const kinds = [...new Set(catalog.packs.map((p) => p.kind).filter(Boolean))];
  for (const k of kinds) {
    filters.append(el("button", { type: "button", "data-kind": k }, k));
  }
  filters.addEventListener("click", (e) => {
    const button = e.target.closest("button[data-kind]");
    if (!button) return;
    kind = button.dataset.kind;
    render();
  });
}

fetch(CATALOG, { cache: "no-cache" })
  .then((res) => (res.ok ? res.json() : Promise.reject(res.status)))
  .then((json) => {
    catalog = json;
    buildFilters();
    render();
  })
  .catch((e) => {
    console.warn("Marketplace:", e);
    state.textContent = t().failed;
  });

document.addEventListener("langchange", render);
}
