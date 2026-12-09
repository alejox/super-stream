# Marketplace de overlays

El marketplace es un **catálogo JSON** publicado en la web de Super Stream
(`web/marketplace/catalog.json`, servido en
`https://alejox.github.io/super-stream/marketplace/catalog.json`). La app lo lee
y permite añadir cada pack como fuente de navegador en un clic; la web lo pinta
como tienda para quien use OBS, Streamlabs Desktop o cualquier otro programa.

El catálogo es el **puente entre motores**: no depende de macOS, de Rust ni del
motor de Super Stream. Cualquier app con fuente de navegador (Super Stream en
Mac, una futura versión para Windows, OBS) consume el mismo archivo y los mismos
packs. Un pack se publica una vez y vale en todas.

## Formato

```json
{
  "version": 1,
  "updated": "2026-12-09",
  "base": "https://alejox.github.io/super-stream/marketplace/",
  "packs": [
    {
      "id": "gta6-escenas",
      "name": "Escenas GTA 6 · Vice City",
      "author": "AlejoxCode",
      "kind": "scenes",
      "description": "…",
      "preview": "previews/gta6-escenas-intro.jpg",
      "gallery": ["previews/…"],
      "page": "https://github.com/alejox/gta6-alertas",
      "download": "https://…/Alertas-GTA6-Escenas.zip",
      "width": 1920,
      "height": 1080,
      "fps": 30,
      "sources": [
        { "name": "Intro", "url": "packs/gta6-escenas/?escena=intro" }
      ],
      "works_with": ["superstream", "obs", "streamlabs-desktop"],
      "tags": ["escenas", "gta"]
    }
  ]
}
```

| Campo | Qué es |
| --- | --- |
| `version` | Versión del formato. La app rechaza un catálogo con una versión mayor que la que conoce. |
| `base` | Las URL relativas (`preview`, `gallery`, `sources[].url`) se resuelven contra esta. Las absolutas se usan tal cual. |
| `kind` | `scenes`, `alerts`, `chat`, `pack` u otro texto. Sólo sirve para filtrar. |
| `width`, `height`, `fps` | Tamaño de página y fps con los que se crea la fuente de navegador. |
| `sources` | Páginas que se pueden añadir directamente como fuente de navegador. Vacío si el pack sólo se instala por otro medio (StreamElements, zip). |
| `works_with` | Dónde funciona: `superstream`, `obs`, `streamlabs-desktop`, `streamelements`, `streamlabs`. Informativo. |
| `download`, `page` | Zip del pack y su página; se abren en el navegador. |

Todos los campos menos `id` y `name` son opcionales en la app (`serde(default)`).

## Qué funciona en Super Stream y qué no

- **Funciona tal cual**: cualquier overlay HTML que no necesite APIs de OBS
  (`window.obsstudio`) ni el runtime de widgets de StreamElements o Streamlabs.
  Los packs de escenas de este catálogo son páginas con parámetros en la URL.
- **No entra en el directo el audio de una fuente de navegador**: WebKit lo
  reproduce en los altavoces, pero la captura de «audio del sistema» excluye a
  la propia app. Los sonidos de las alertas hay que meterlos por otra fuente.
- **WebKit no reproduce WebM VP9 con alfa**. Para vídeo con transparencia,
  HEVC con alfa en `.mov`.
- **Lo que dependa de StreamElements sigue dependiendo de StreamElements**:
  un overlay creado allí con el JWT se añade por su URL, igual que en OBS.

## Publicar un pack nuevo

1. Sube el HTML del overlay a `web/marketplace/packs/<id>/` (o a cualquier
   servidor con HTTPS) y una preview JPG a `web/marketplace/previews/`.
2. Añade su entrada a `catalog.json`. Si tiene varias páginas (una por escena),
   cada una va en `sources`.
3. Al hacer push a `main`, la Action de Pages publica la web y el catálogo. La
   app lo descarga cada vez que se abre el marketplace.

Para probar un catálogo local sin publicarlo:
`SUPERSTREAM_MARKETPLACE_URL=http://localhost:8080/marketplace/catalog.json`.
