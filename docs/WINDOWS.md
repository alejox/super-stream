# Super Stream para Windows

Super Stream nació en macOS (Metal, VideoToolbox, ScreenCaptureKit). La
versión para Windows no es una capa de compatibilidad: tiene su propio motor,
escrito para Windows, y comparte con la de Mac todo lo que no depende del
sistema. Este documento explica cómo está hecha, qué funciona ya y qué falta.

## Qué comparten las dos versiones

| Pieza | Dónde vive | Mac | Windows |
|---|---|---|---|
| Configuración (escenas, fuentes, destinos, ajustes) | `crates/core/src/config.rs` | ✓ | ✓ |
| Empaquetado FLV / Enhanced RTMP | `crates/core/src/flv.rs`, `rtmp.rs` | ✓ | ✓ |
| Reparto a N destinos con reconexión | `crates/core/src/output.rs` | ✓ | ✓ |
| Grabación MP4 a prueba de cierres | `crates/core/src/recorder.rs` | ✓ | ✓ |
| Twitch (chat, EventSub, Enhanced Broadcasting) y YouTube | `crates/core/src/twitch`, `youtube` | ✓ | ✓ (inicio de sesión con un clic, chat, bot y alertas) |
| Idioma (español / inglés) | `crates/core/src/i18n.rs` | ✓ | ✓ |
| Interfaz (GPUI) y tema «Super Stream» | `src/ui` (Mac) y `crates/app-windows/src/ui` | ✓ | ✓ |
| Marketplace de overlays | `web/marketplace/catalog.json` | ✓ | ✓ (la web; los packs se añaden con «Navegador…») |

El núcleo (`superstream-core`) es Rust portable sin `unsafe` y se prueba en
Linux, macOS y Windows (`cargo test -p superstream-core`). Lo que necesita del
sistema (prioridad de los hilos, espacio libre en disco) lo pide a través de
ganchos que cada app instala al arrancar (`core::threads`, `core::disk`).

### El puente para los packs

Un pack del marketplace es una página web más una entrada en el catálogo JSON.
La app de Mac lo carga como fuente de navegador; OBS y Streamlabs como *Browser
Source*; la app de Windows, con WebView2. El pack no sabe en qué
sistema corre: ese es el puente. Ver [MARKETPLACE.md](MARKETPLACE.md).

## El motor de Windows

Todo el código `unsafe` vive en `crates/platform-windows`, el equivalente de
`crates/platform` en Mac. La app (`crates/app-windows`) es Rust seguro.

| Etapa | Mac | Windows |
|---|---|---|
| Captura de pantalla y ventanas | ScreenCaptureKit | Windows.Graphics.Capture (texturas D3D11, sin pasar por la CPU) |
| Cámaras | AVFoundation | Media Foundation (Source Reader) |
| Archivos de vídeo | AVAssetReader | Media Foundation (Source Reader, audio remuestreado a 48 kHz) |
| Composición | Metal | Direct3D 11 (`compositor.rs`: capas con recorte, opacidad, giro; HLSL) |
| Conversión a NV12 | Metal | D3D11 Video Processor (en la GPU) |
| Codificación H.264 | VideoToolbox | Media Foundation Transform por hardware (NVENC, AMF, QuickSync); software si no hay GPU compatible. Uno por lienzo y uno por calidad de Twitch |
| Audio | Core Audio | WASAPI (micrófono y *loopback* del sistema) → mezcla a 48 kHz → AAC (Media Foundation) |
| Prioridad en tiempo real | QoS de Darwin | MMCSS («Games», «Pro Audio») y prioridades de hilo |

El flujo: cada fuente deja su último frame en una textura; a la cadencia del
proyecto el compositor pinta el lienzo, el Video Processor lo convierte a NV12
y el codificador lo entrega en Annex B. `core::h264` lo pasa a AVCC, extrae
SPS/PPS para la cabecera `avcC`, y el paquete FLV resultante va al repartidor y
al grabador del núcleo, exactamente igual que en Mac.

## Qué funciona ya

- La ventana con el mismo orden que en Mac: preview arriba y el dock
  Escenas | Fuentes | Mezclador de audio | Destinos | Controles.
- Escenas (crear, borrar, cambiar con Ctrl+1…9).
- Fuentes: pantallas, ventanas, cámaras, imágenes (PNG, JPEG, WebP, GIF) y color;
  visibilidad, orden y borrado.
- Vídeos («Vídeo…» en el + de Fuentes): MP4, MOV, MKV, WMV, AVI y lo que
  decodifique Windows (también sonidos como MP3 o WAV), con bucle y silencio en
  el lápiz. La imagen va a su hora y el audio entra en la mezcla al mismo
  reloj; oculto no se reproduce y al mostrarlo empieza desde el principio. Se
  decodifica con Media Foundation en un hilo por vídeo.
- Fuente de navegador («Navegador…» en el + de Fuentes): una URL o un archivo
  HTML local con fondo transparente, tamaño, fps (10–60) y CSS propio, como en
  Mac. Sirve para overlays de StreamElements o Streamlabs y los packs del
  marketplace. Usa el runtime de Microsoft Edge WebView2, que ya viene con
  Windows 10 y 11 (si falta, el registro dice dónde descargarlo). La página se
  vuelve a abrir sola si se cuelga o se cierra su proceso.
- Texto, cuenta atrás, reloj y espectadores (Twitch + YouTube), con su
  formato, color y caja de fondo. Las cuentas atrás se empiezan, paran y
  reinician desde su fila en Fuentes y pueden arrancar solas al mostrarse.
- Chat en pantalla («Chat…»): los últimos mensajes de Twitch y YouTube con sus
  estilos, logos y emotes; sin mensajes se ven unos de ejemplo sólo en el
  preview.
- Mensaje del chat en pantalla: en el chat, el botón de la pantalla que sale al
  pasar el ratón por un mensaje lo muestra en el directo (y lo vuelve a quitar).
- Alertas de Twitch: suscripciones, renovaciones y regalos, en cola y con
  «Probar» (la prueba no se ve mientras emites o grabas). Como Windows usa un
  solo codificador, salen en todos los destinos, no sólo en Twitch.
- Los textos se dibujan con DirectWrite (Segoe UI, Cascadia Mono, Georgia),
  fuera del hilo del compositor.
- Lienzo vertical (Ajustes): 720×1280, 1080×1920 o 1080×1350, con su bitrate.
  Se compone y codifica aparte, a la vez que el horizontal y con el mismo audio.
  Cada destino elige su lienzo con el botón de la pantalla o el móvil de su
  fila (TikTok e Instagram van al vertical por defecto) y cada fuente se
  muestra u oculta en vertical con el botón del móvil. El preview enseña los
  dos lienzos juntos. Al activarlo, las fuentes se colocan encajando su sitio
  del horizontal y luego se mueven en cada lienzo por separado; la grabación
  es del horizontal.
- Edición en el preview, como en Mac: pulsar una fuente la selecciona y
  arrastrarla la mueve; las esquinas la escalan en proporción (con Mayús,
  libre) y los laterales la recortan (con Alt, también las esquinas). Imán con
  guías a los bordes y al centro del lienzo y a las demás fuentes (Mayús lo
  desactiva). Flechas para empujarla (con Mayús, de 10 en 10), Supr para
  quitarla y Esc para soltarla. Botones para ajustarla al lienzo o centrarla.
  Con el lienzo vertical se edita el lienzo que se pulsa.
- Mezclador: micrófono y sonido del sistema con volumen, silencio y vúmetro.
- Destinos RTMP/RTMPS (Twitch, YouTube, Kick, TikTok, Instagram, X o un servidor
  propio); emisión a varios a la vez con reconexión.
- Twitch Enhanced Broadcasting (lápiz del destino de Twitch), como en Mac:
  antes de emitir se pregunta a Twitch qué calidades quiere según el equipo
  (CPU, memoria, Windows y GPU con su driver), se codifica cada una con su
  propio codificador H.264 por hardware (el Video Processor escala el lienzo
  a cada tamaño en la GPU) y van todas, con el audio, por una única conexión
  Enhanced RTMP multipista. Todas ponen los keyframes en los mismos frames.
  Con Dual Format va también el lienzo vertical. Si Twitch no lo permite o un
  codificador no se abre, Twitch recibe la emisión normal; si la conexión no
  se recupera, se vuelve a pedir la configuración. Windows sólo ofrece H.264
  (sin HEVC ni AV1). El modo prueba (`bandwidthtest`) está en el mismo
  diálogo. La lógica común (petición, plan e intercalado) está en
  `crates/core/src/twitch/enhanced.rs`.
- Cuentas de Twitch y YouTube (botón «Cuentas» en Destinos o en la barra de
  título): Twitch con el código de su página y YouTube autorizando en el
  navegador. La clave de emisión se pone sola en su destino y la sesión se
  retoma al abrir.
- Chat de Twitch y YouTube juntos a la derecha del preview: escribir a una
  plataforma o a las dos, mensajes borrados por moderación, Super Chats,
  suscripciones y raids, espectadores de YouTube y la hora (menú «⋯»). Se
  oculta y se muestra con «Chat» en la barra de título.
- Emotes con imagen: los de Twitch, 7TV, BetterTTV y FrankerFaceZ (se pueden
  quitar en «⋯») y los emojis de YouTube.
- Comandos de Twitch con sugerencias al escribir «/»: `/me`, `/ban`,
  `/timeout`, `/clear`, `/slow`, `/followers`, `/subscribers`, `/emoteonly`,
  `/shoutout`, `/raid`, `/mod`, `/vip`, `/marker`, `/commercial`…
- Bot del chat (botón «Bot» en la cabecera del chat), igual que en Mac:
  comandos con espera y sólo para mods, mensajes automáticos cada cierto
  tiempo y respuestas a seguidores, suscripciones, regalos, raids, bits y
  Super Chats. Escribe con tu cuenta en Twitch y, si se activa, en YouTube.
- Grabación MP4 (H.264 + AAC) mientras se emite o por separado.
- Ajustes de resolución, FPS, bitrates y carpeta de grabaciones.
- Preview del lienzo (10 fps) y estadísticas: codificador, GPU, fps, kbps,
  frames perdidos.

## Instalar

Cada release trae dos descargas:

- `SuperStream-X.Y.Z-windows-x64-setup.exe`: el instalador. No pide permisos
  de administrador: se instala para tu usuario en
  `%LOCALAPPDATA%\Programs\Super Stream` (el primer diálogo deja instalarlo
  para todos en Archivos de programa). Añade Super Stream al menú Inicio, y si
  se marca, al escritorio, y se desinstala desde Configuración → Aplicaciones.
  Si Super Stream está abierto al actualizar, lo cierra antes. Si falta el
  runtime de WebView2 (la fuente de navegador), ofrece descargarlo.
- `SuperStream-X.Y.Z-windows-x64.zip`: la versión portable, sin instalar.

Requiere Windows 10 1903 o posterior de 64 bits. La configuración y el
registro (`%APPDATA%\Super Stream`) se conservan al actualizar y al
desinstalar.

Mientras el instalador no esté firmado, SmartScreen avisa la primera vez: «Más
información» → «Ejecutar de todas formas».

### Cómo se empaqueta

`scripts/package-windows.ps1` compila, firma si hay certificado y genera el
zip y el instalador con [Inno Setup 6](https://jrsoftware.org/isinfo.php)
(`resources/windows/SuperStream.iss`). El .exe lleva su icono
(`resources/windows/SuperStream.ico`, generado por `scripts/make-icon.py`) y su
versión, que pone `crates/app-windows/build.rs`; `scripts/release.sh` sube la
versión de la app de Mac y la de Windows a la vez.

Para firmar, añade a los secretos del repositorio `SUPERSTREAM_SIGN_PFX` (el
certificado de firma de código `.pfx` en base64:
`[Convert]::ToBase64String([IO.File]::ReadAllBytes("cert.pfx"))`) y
`SUPERSTREAM_SIGN_PASSWORD`. La Action de releases firma entonces el .exe, el
instalador y el desinstalador con `signtool` (SHA-256 y sello de tiempo); sin
ellos se publica sin firmar.

## Qué falta

- Firmar las releases (hace falta un certificado de firma de código).

## Compilar y probar

En Windows 10 1903 o posterior con Rust estable (`rustup`) y las *Build Tools*
de Visual Studio (enlazador MSVC):

```powershell
git clone https://github.com/alejox/super-stream
cd super-stream
cargo run --release -p superstream-windows
```

Para iniciar sesión, la build necesita el Client ID de Twitch y, si se quiere,
el cliente OAuth de YouTube: en `.env.local` en la raíz
(`SUPERSTREAM_TWITCH_CLIENT_ID=…`, `SUPERSTREAM_YOUTUBE_CLIENT_ID=…`,
`SUPERSTREAM_YOUTUBE_CLIENT_SECRET=…`) o como variables de entorno al compilar.
Sin cliente de YouTube integrado, la ventana «Cuentas» deja pegar uno propio.

El registro queda en `%APPDATA%\Super Stream\superstream.log` junto a la
configuración. La Action `.github/workflows/windows.yml` compila cada cambio y
deja el instalador y el zip como artefacto (`SuperStream-windows-x64`); cada
release de Mac añade también los de Windows con su SHA-256.

Para generar el instalador en local hace falta Inno Setup 6 (el script lo
instala con winget si no está):

```powershell
pwsh scripts\package-windows.ps1
```

Desde Linux o macOS se puede comprobar que todo compila para Windows sin
tenerlo (`rustup target add x86_64-pc-windows-msvc`):

```sh
cargo check -p superstream-windows --target x86_64-pc-windows-msvc
```

## Estructura

```
crates/core/              núcleo portable (config, flv, rtmp, output, recorder, h264, twitch, youtube, i18n)
crates/platform/          macOS: toda la FFI (Metal, VideoToolbox, ScreenCaptureKit…)
crates/platform-windows/  Windows: toda la FFI (D3D11, WGC, Media Foundation, WASAPI, Direct2D/DirectWrite, WebView2)
crates/app-windows/       app de Windows (motor + interfaz GPUI)
src/                      app de macOS (motor + interfaz GPUI)
```
