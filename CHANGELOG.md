# Changelog

## 0.8.0 (en desarrollo)

Validacion en KDE Plasma 6.8 (Wayland, Qt 6.11) sobre Fedora 44 en una maquina virtual aislada, con Honey instalado como `libfreetype.so.6` de todo el sistema (KWin, plasmashell, Dolphin, Kate, Konsole, Firefox).

- Rasterizador de `honey-core` reescrito: cobertura de area analitica exacta por acumulacion de area con signo (sin supermuestreo de 8 lineas), subdivision adaptativa de curvas Bezier con tolerancia de 0.03 px y sin asignaciones de memoria por scanline. Regla de relleno non-zero correcta para contornos solapados de fuentes variables.
- `FT_Render_Glyph`, `FT_Glyph_To_Bitmap` y `FT_Outline_Get_Bitmap` rasterizan ahora el `FT_Outline` real del cliente: se respetan `FT_Outline_Translate` (posicionamiento subpixel de Qt/Cairo, reglas 2 y 7 de Quartz), `FT_Outline_Transform`, `FT_Set_Transform` y el emboldening. Antes se re-rasterizaba desde el archivo y se perdia el desplazamiento.
- Modos `FT_RENDER_MODE_LCD` y `LCD_V`: se respeta el formato binario que exige la ABI (3 muestras por pixel) con cobertura R=G=B. Corrige el texto ilegible de todas las aplicaciones Qt en sesiones Plasma, cuyo valor por defecto es `XftSubPixel=rgb`, sin introducir franjas cromaticas.
- `FT_Outline_Get_Bitmap` implementado (antes devolvia exito con el bitmap vacio; ruta de glifos de Skia).
- `FT_Outline_EmboldenXY`, `FT_Outline_Embolden` y `FT_GlyphSlot_Embolden` implementados (negrita sintetica de Qt y Cairo); nuevo `FT_Outline_Get_Orientation`.
- `FT_Outline_Decompose` con semantica exacta de FreeType: puntos medios implicitos entre controles conicos consecutivos, contornos que empiezan fuera de curva, segmento de cierre, `shift` y `delta`.
- Escalado con aritmetica de FreeType: `x_scale`/`y_scale` en 16.16 producian valores 64 veces menores; redondeo 26.6 de `FT_Set_Char_Size`, resoluciones y anchos independientes, metricas globales ajustadas a la rejilla. `linearHoriAdvance` exacto.
- Fuentes variables: `FT_Get_MM_Var` (bloque unico liberable con `free()`), `FT_Get_Var_Axis_Flags`, `FT_Set/Get_Var_Design_Coordinates`, `FT_Set/Get_Var_Blend_Coordinates`, `FT_Set_Named_Instance` e instancias con nombre via `face_index >> 16`. Lectura de `fvar` en `honey-core` y aplicacion de `gvar`/`HVAR`.
- Corregido un fallo de segmentacion en `FT_Glyph_Copy` (interpretaba un `FT_Glyph` como `FT_GlyphSlot`) y la mutacion del glifo origen en `FT_Glyph_To_Bitmap` con `origin`.
- `FT_Glyph_Get_CBox` respeta los modos `GRIDFIT`, `TRUNCATE` y `PIXELS`.
- Paridad de nombres con FreeType: familia tipografica (ID 16) y subfamilia (ID 17) antes de las heredadas; `FT_STYLE_FLAG_BOLD` solo desde `fsSelection`; numero de instancias en los bits 16-30 de `style_flags`.
- Enlazado: se elimina el script de version anonimo adicional, incompatible con GNU ld 2.46 y el script que ya genera rustc (el shim no compilaba en Fedora 44).
- La suite ABI documentada cargaba en realidad la FreeType del sistema por el SONAME; el procedimiento enlaza ahora `target/release/libfreetype.so.6`.
- Nuevas herramientas: `examples/test_differential_parity.c` (6131 comprobaciones contra FreeType 2.14.3, 0 fallos), `examples/qt_specimen.cpp` y `scripts/vm-kde-testbed.sh`.
- Dilatacion de Quartz geometrica (`CGContextSetFontDilation`): cada borde del contorno se desplaza hacia fuera una distancia constante en pixeles de dispositivo (`QUARTZ_FONT_DILATION_PX = 0.105`) antes de rasterizar, en lugar de la ganancia multiplicativa sobre la cobertura. El contorno dilatado se guarda con precision de 1/4096 px para que la distancia no se cuantice a 1/64 px en los bordes alineados a los ejes. Reproduce el patron medido en macOS: los pixeles de borde parciales se oscurecen, no aparece halo claro alrededor del glifo y los ojos de 'e' y 'a' no se cierran. Avances y metricas no cambian.
- Calibracion con la metodologia de quartzFree (mismo motor con y sin suavizado): 'e' de 16 px gana +16.12% de energia de tinta (macOS Sequoia, Helvetica 16 pt: +16.06%). Prueba `test_quartz_dilation_matches_macos_measurement` con banda 15.5% a 16.7%.
- Validacion con Inter Variable instalada desde la interfaz de KDE (`kfontinst`) como fuente del sistema: sin pixeles cromaticos, pesos 300 a 900 por instancias con nombre, +9.9% de tinta frente a FreeType con hinting en fondo claro y +14.5% en fondo oscuro (Noto Sans: +11.6%). Evidencias: [comparativa](docs/issues/captura_inter_especimen_comparativa.png), [zoom 11 pt](docs/issues/captura_inter_zoom_11pt_comparativa.png), [ajustes de fuentes](docs/issues/captura_kde_inter_ajustes_fuentes.png).
- `examples/quartz_ink_probe.c`: imprime la matriz de pixeles de un glifo en la notacion de quartzFree y su energia de tinta. `examples/qt_specimen.cpp` acepta `HONEY_SPECIMEN_FAMILY` para cambiar de familia.

## 0.7.0

- Arquitectura de Paridad Quartz 1:1 basada en la investigacion empirica de macOS Sequoia (CoreGraphics, CoreText y SkyLight/Metal).
- Eliminacion definitiva del atajo de peso forzado: se retira la promocion artificial de fuentes Regular a SemiBold (`weight: semibold`), restaurando la jerarquia y elegancia tipografica original.
- Calibracion exacta de parametros de dilatacion optica (*stem darkening*) en FreeType (`cff:darkening-parameters` y `autofitter:darkening-parameters`) para replicar el incremento de +13.4% a +16.0% de absorcion energetica medido empiricamente en Quartz.
- Incorporacion del motor nativo en **Rust** (`crates/honey-core`): rasterizador analitico fraccionario, dilatacion optica, decodificador vectorial de fuentes (`ttf-parser 0.25`) y composicion en gamma lineal ($\gamma = 1.0$) con rendimiento verificado de mas de 114 millones de operaciones por segundo.
- Incorporacion de la herramienta CLI en Rust (`crates/honey-bench`) para benchmarking fotometrico y telemetria numerica de tinta.
- Incorporacion de `crates/honey-shim` (`cdylib`): biblioteca con C ABI completa para drop-in replacement de `libfreetype.so.6`.
- Cobertura integral de la C ABI de FreeType 2 en Rust: decodificacion de tablas OpenType (`FT_Load_Sfnt_Table`, `FT_Sfnt_Table_Info`), descomposicion de contornos vectoriales Bezier (`FT_Outline_Decompose`), gestion desacoplada de objetos glifo (`FT_Get_Glyph`, `FT_Done_Glyph`), kerning, versionado e intercepcion dinamica de Cairo (`cairo_show_glyphs`).
- Compatibilidad integral con Gecko/Mozilla (Firefox, Zen Browser): implementacion de `FT_Outline_Embolden`, `FT_Outline_EmboldenXY` y `FT_Outline_Get_Bitmap`, resolviendo la carga dinamica de XPCOM en navegadores basados en Gecko.
- Correccion en `FT_Bitmap_Convert` y `FT_Bitmap_Done` para asignacion, alineacion de paso (*stride*) de 4 bytes y liberacion compatible de buffers de mapas de bits.
- Optimizacion en `installer.sh` para deteccion automatica del binario precompilado y entorno Cargo multiusuario/sudo.
- Configuracion automatica de enlazado ELF con `SONAME libfreetype.so.6` y script de version ELF para sustitucion transparente en el cargador dinamico `ld.so`.
- Integracion de cliente exhaustivo de pruebas en C (`examples/test_comprehensive_abi.c`) con 16 comprobaciones binarias superadas contra fuentes reales de Linux (`AdwaitaSans-Regular.ttf`).
- Shaders de composicion fotometrica en gamma lineal ($\gamma = 1.0$) para compositores Wayland (`shaders/wayland/quad_linear_blend.frag`) compatibles con wlroots, Hyprland, Sway y KWin.
- Comandos de gestion de sistema integrados en el CLI (`honey install-system`, `honey status-system`, `honey restore-system`).
- Plantillas de empaquetado para distribuciones Linux: Arch Linux (`PKGBUILD`), Debian/Ubuntu (`dpkg-divert`) y Fedora (`honey-freetype.spec`).
- Documentos de memoria tecnica: `docs/MEMORIA_TECNICA_DESARROLLO_MACOS.md` y `docs/MEMORIA_TECNICA_DESARROLLO_LINUX.md`.
- Documento maestro de arquitectura: `docs/PLAN_REEMPLAZO_NATIVO_FREETYPE_RUST.md`.
- Eliminacion de la intervencion invasiva de lanzadores de escritorio para VSCodium: se retiran el parcheo de `codium.desktop`, el lanzador secundario `codium-honey.desktop` y la generacion forzada de perfiles aislados en `~/.config/VSCodium-Honey`, respetando plenamente la configuracion nativa del usuario y sus extensiones.
- Implementacion complementaria en C (`native/libhoney_quartz.c`).

## 0.6.0

- Agrega soporte integral para aplicaciones Electron (VS Code, VSCodium, Cursor, Antigravity, Obsidian, Slack, Discord, Element, Spotify, etc.) para imitar la calidad de renderizado de texto de macOS.
- Agrega integración con **Flatpak** (`flatpak override --user`): otorga acceso de lectura a Fontconfig e inyecta `FREETYPE_PROPERTIES` y variables de sesión a todas las apps Flatpak.
- Amplía la detección de navegadores a rutas XDG y Flatpak para **Firefox, Zen Browser, Floorp, Waterfox y LibreWolf** (sincronizando `userChrome.css`, `userContent.css` y `user.js`).
- Elimina los bordes delgados y afilados cambiando el hinting a `hintnone` (`hinting=false` / `--font-render-hinting=none`) en Fontconfig, GTK 3/4, xsettingsd, KDE y Electron.
- Promueve el peso base de la interfaz y fuentes predeterminadas a `SemiBold` (peso 600) en Fontconfig y KDE para dar volumen, solidez y cuerpo grueso a ventanas, menús y editores.
- Habilita `truetype:no-stem-darkening=0` en `FREETYPE_PROPERTIES` y `<edit name="stemdarkening">` en Fontconfig para asegurar la solidez y grosor de trazo en fuentes TrueType (Inter, JetBrains Mono, SF Pro, Roboto).
- Sincroniza banderas globales e individuales de Electron (`--disable-lcd-text`, `--font-render-hinting=none`, `--enable-font-antialiasing`) a través de archivos `.conf` en `~/.config/` y `~/.var/app/*/config/`.
- Añade el comando `honey launch-electron COMANDO [ARGS]` (y alias como `launch-code` y `launch-cursor`) para ejecutar cualquier aplicación Electron con el perfil de render macOS.

## 0.5.3

- Activa FreeType stem darkening controlado (`no-stem-darkening=0`) y peso base Medium 500 para dar a la tipografía el cuerpo justo, solidez y redondeo limpio característico del renderizado de macOS.
- Mantiene hinting ligero (`hintslight`) para preservar la curvatura geométrica perfecta en editores, terminales y ventanas.

## 0.5.2

- Implementa engrosamiento tipográfico inteligente con hinting ligero (`hintslight`) y no-stem-darkening en FreeType.
- Corrije la renderización en sitios web eliminando el destructivo `-webkit-text-stroke` de `userContent.css`.
- Restaura el antialiased smoothing nativo respetando los pesos tipográficos naturales en Firefox, GTK, KDE y Electron.
- Añade renderizado y tipografía nativa estilo macOS (SF Pro/Inter, letter-spacing -0.15px, peso 500 en pestaña activa) para la interfaz de Firefox en `userChrome.css`.

## 0.5.1

- Añade un trazo web neutral para todas las páginas sin modificar su diseño.
- No fuerza familia, peso, tamaño, color, márgenes ni estilos propios del sitio.

## 0.5.0

- Mueve el ajuste de Firefox a `userChrome.css`, limitado a su interfaz, con peso semibold 600.
- Retira por completo el override de páginas web y la regla específica de Gemini.
- Conserva iconos y SVG sin alterar.

## 0.4.9

- Refuerza el texto anidado de `gemini.google.com` con peso 500 y trazo 0.16 px.
- Mantiene SVG, iconos y la interfaz de Firefox fuera de la regla.

## 0.4.8

- Retira el peso Inter Medium de la interfaz GTK para no engrosar el navegador.
- Añade `userContent.css` de Firefox con peso 500 y un trazo sutil solo para páginas web.
- Habilita la hoja por perfil y restaura los archivos originales con `honey reset`.

## 0.4.7

- Eleva a 500 el peso base de las fuentes KDE para dar más cuerpo a Dolphin y sus diálogos.
- Conserva pesos KDE semibold/bold existentes y mantiene GTK/Firefox separado.

## 0.4.6

- Usa Inter Medium únicamente en la interfaz GTK/Firefox para un trazo geométrico más visible.
- Mantiene la fuente KDE y el contenido web en sus pesos normales.
- Conserva hinting medio y antialiasing en escala de grises.

## 0.4.5

- Usa hinting medio como ajuste sutil de grosor sin forzar Inter Medium ni pesos KDE globales.
- Mantiene la escala de grises y los pesos explícitos de cada aplicación.

## 0.4.4

- Retira el peso global Inter Medium porque endurecía demasiado la interfaz de Firefox y GTK.
- Vuelve a `hintslight` como valor predeterminado, conservando `rgba=none` y la capa de sesión KDE.

## 0.4.3

- Ajuste experimental de peso de interfaz, reemplazado por el perfil conservador en 0.4.4.

## 0.4.2

- Usa hinting medio para dar más cuerpo al texto manteniendo antialiasing en escala de grises.
- Sincroniza el mismo hintstyle en Fontconfig, GTK, xsettingsd, KDE y lanzadores Electron.

## 0.4.1

- Corrige lanzadores locales de VSCodium que eludian el entorno de sesión de Honey.
- Hace que `launch-codium` y `launch-honey-codium` exporten explícitamente el perfil de render.
- Prefiere el VSCodium visible en `PATH`, conservando compatibilidad con instalaciones en `/opt`.
- Genera un override KDE reversible y conserva el lanzador original antes de modificarlo.

## 0.4.0

- Cambia la estrategia principal a una capa de sesión KDE mediante `environment.d` y `plasma-workspace/env`.
- Importa `HONEY_ACTIVE`, `HONEY_FONTCONFIG` y `FREETYPE_PROPERTIES` en systemd user/DBus cuando es posible.
- Deja de depender de lanzadores `.desktop` por aplicación como mecanismo principal.
- Restaura flags y lanzadores locales heredados de pruebas anteriores cuando `honey apply` o `honey reset` encuentran respaldos.

## 0.3.2

- Agrega `codium-honey.desktop` como instancia separada para KDE.
- Agrega `honey launch-honey-codium` con `user-data-dir` y extensiones aisladas.
- Expone la ruta del launcher Honey en `honey status`, `doctor` y `paths`.

## 0.3.1

- Corrige el lanzador de Codium para usar `/usr/bin/codium`, que si reenvia flags a Electron.
- Corrige `honey launch-codium` para usar el wrapper en lugar del binario directo.

## 0.3.0

- Agrega compatibilidad para GTK 3, GTK 4, xsettingsd y KDE/kdeglobals.
- Alinea flags de Electron/Codium para que VSCodium use hinting ligero.
- Agrega override de lanzador `.desktop` para que VSCodium abierto desde KDE use Honey.
- Agrega `honey launch-codium` para lanzar Codium con flags explicitamente.
- Guarda originales de configs modificadas para poder restaurar con `honey reset`.
- Amplia `honey status` y `honey doctor` con diagnostico de toolkits.

## 0.2.0

- Reorienta Honey como capa tipografica de usuario.
- Agrega perfil `fontconfig` versionado.
- Cambia la CLI a `apply`, `reset`, `status`, `doctor` y `paths`.
- Actualiza documentacion para instalacion, uso y modelo de render.
- Agrega ejemplo de diagnostico con `fc-match`.

## 0.1.0

- Estructura inicial del proyecto Honey.
- Instalador local con `install`, `uninstall`, `doctor` y `paths`.
- CLI inicial.
- Documentacion inicial.
