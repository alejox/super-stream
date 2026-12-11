<p align="center">
  <img src="docs/icon.png" width="128" height="128" alt="Icono de Super Stream">
</p>

<h1 align="center">Super Stream</h1>

<p align="center">
  <b>Un directo. Todas las pantallas.</b><br>
  App nativa de macOS para emitir a YouTube, Twitch, Kick, TikTok, Instagram y X a la vez. Escrita en Rust.<br>
  <sub>Based on <a href="https://github.com/midudev/midulive">Midulive</a> by midudev.</sub>
</p>

<p align="center">
  <a href="https://github.com/alejox/super-stream/releases/latest"><b>Descargar para macOS</b></a>
  &nbsp;·&nbsp;
  <a href="https://alejox.github.io/super-stream/">Web</a>
  &nbsp;·&nbsp;
  <a href="docs/GUIDE.md">Guía</a>
  &nbsp;·&nbsp;
  <a href="docs/DEVELOPMENT.md">Compilar desde el código</a>
</p>

<p align="center">
  <img src="docs/screenshot.png" alt="Super Stream con un lienzo horizontal y otro vertical, emitiendo a YouTube, Twitch, Kick y TikTok">
</p>

## Qué hace

- **Multistream** a YouTube, Twitch, Kick, Instagram, TikTok, X o cualquier servidor RTMP. Se codifica una vez y se envía a todos; si un destino se cae, se reconecta solo.
- **Horizontal y vertical a la vez**: un segundo lienzo 9:16 con su propia disposición para TikTok, Instagram y YouTube Shorts.
- **Twitch y YouTube integrados**: inicia sesión y la clave de emisión se configura sola. Los dos chats en un panel, título y categoría desde la app, Twitch Enhanced Broadcasting.
- **Fuentes**: pantalla, ventana, cámara, micro, imágenes, vídeo, texto, cuentas atrás, páginas web (overlays) y chat en pantalla.
- **Fondo de cámara sin croma**, en el Neural Engine.
- **Grabación** a MP4 directamente de la emisión, sin segunda codificación. El archivo se abre aunque el Mac se apague.
- **Pensada para directos largos**: bitrate adaptativo si la subida flojea, y cámaras, micros y capturas que se recuperan solas.
- En **español e inglés**.

## Ligera por diseño

El vídeo nunca pasa por la CPU: captura, composición (Metal), vista previa y codificación por hardware (VideoToolbox) comparten los mismos búferes de la GPU. Si no cambia nada en pantalla, no se vuelve a dibujar. Sin Electron, sin Chromium, sin ffmpeg.

Medido con el motor de Midulive (el mismo que usa Super Stream) frente a OBS Studio 33, con la misma escena (pantalla 4K, cámara 4K, micro y un overlay web), H.264 1080p30 a 6000 kbps en un M4 Max:

|                    | Super Stream | OBS Studio 33 | Diferencia  |
| ------------------ | ------------ | ------------- | ----------- |
| CPU (un núcleo)    | **27 %**     | 37 %          | 27 % menos  |
| Memoria            | **659 MB**   | 1.579 MB      | 58 % menos  |
| Tiempo de GPU      | **73 ms/s**  | 120 ms/s      | 39 % menos  |
| Hilos              | **46**       | 131           | 65 % menos  |

## Instalar

1. Descarga el último `SuperStream-…-macos-arm64.zip` de [Releases](https://github.com/alejox/super-stream/releases/latest).
2. Descomprímelo y mueve **SuperStream** a Aplicaciones.
3. Ábrela, pon tus claves de emisión en **Ajustes → Emisión** (`⌘,`) y mantén pulsado **Iniciar transmisión**.

Requiere macOS 14 o superior con Apple Silicon.

**Windows**: descarga `SuperStream-…-windows-x64-setup.exe` de
[Releases](https://github.com/alejox/super-stream/releases/latest) y ábrelo (no
pide permisos de administrador), o usa el zip portable. Requiere Windows 10
1903 o posterior de 64 bits. Tiene su propio motor (Direct3D 11, Media
Foundation, WASAPI) sobre el mismo núcleo y la misma interfaz; los detalles
están en [docs/WINDOWS.md](docs/WINDOWS.md).

## Compilar desde el código

```sh
git clone https://github.com/alejox/super-stream && cd super-stream
cargo run --release                        # macOS
cargo run --release -p superstream-windows # Windows
```

El repositorio es un *workspace*: `crates/core` (todo lo portable: config,
RTMP, FLV, MP4, Twitch, YouTube), `crates/platform` (macOS),
`crates/platform-windows` y `crates/app-windows` (Windows), y `src/` (la app de
macOS).

Para iniciar sesión en Twitch o YouTube necesitas tus propias credenciales de app en `.env.local` (`SUPERSTREAM_TWITCH_CLIENT_ID`, `SUPERSTREAM_YOUTUBE_CLIENT_ID`, `SUPERSTREAM_YOUTUBE_CLIENT_SECRET`): ver [Development](docs/DEVELOPMENT.md#platform-credentials).

La web (`web/`) se publica en GitHub Pages con la Action de `.github/workflows/pages.yml` cada vez que cambia en `main`.


## Marketplace de overlays

Desde **Fuentes → + → Marketplace de overlays…** (o el menú Emisión) la app
descarga un catálogo público de packs (escenas, alertas, chats) y añade el que
elijas como fuente de navegador, ajustado al lienzo. El mismo catálogo se ve en
[la web](https://alejox.github.io/super-stream/marketplace/) para quien use OBS
o Streamlabs: cada pack es una página web y el catálogo, un JSON. El formato y
cómo publicar un pack están en [docs/MARKETPLACE.md](docs/MARKETPLACE.md).

## Qué cambia respecto a Midulive

Super Stream es un fork de [Midulive](https://github.com/midudev/midulive) con:

- Nombre, icono, identificador de bundle (`com.alejox.superstream`) y rutas propias (`~/Library/Application Support/Super Stream`, `~/Library/Logs/Super Stream`).
- Tema visual propio en la app: azul noche, cian eléctrico y magenta.
- Web nueva con su propia identidad.
- Los avisos de moderador en el chat ya no dependen de un canal concreto: cualquier mensaje de alguien con insignia de moderador que mencione a alguien con `@` se destaca.

El motor, las fuentes, la emisión y todo lo demás es el de Midulive.

## Gracias

A [midudev](https://github.com/midudev) por Midulive, y a [OBS Studio](https://obsproject.com) por abrir el camino. Super Stream es un proyecto independiente: no es la Midulive oficial ni está respaldada por su autor.

## Licencia

Super Stream es software libre bajo la [GNU GPL v3](LICENSE), con los [términos adicionales](NOTICE.md) heredados de Midulive:

- **Atribución**: todo lo que parta de este código debe decir *"Based on Midulive by midudev"* en su ventana «Acerca de».
- **Nombre e icono**: los forks necesitan su propio nombre e icono. Ver [TRADEMARKS.md](TRADEMARKS.md).

Las licencias de terceros están en [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md). Los logos de las plataformas son marcas de sus propietarios.
