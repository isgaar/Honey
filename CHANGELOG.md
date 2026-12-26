# Changelog

## 0.8.0 (en desarrollo)

Validacion en KDE Plasma 6.8 (Wayland, Qt 6.11) sobre Fedora 44 en una maquina virtual aislada, con Honey instalado como `libfreetype.so.6` de todo el sistema (KWin, plasmashell, Dolphin, Kate, Konsole, Firefox).

- Nuevo `honey apps [apply|reset|status] [chromium|zed|desktop|flatpak [APP...]]`: lleva Honey a los programas que no cargan la `libfreetype.so.6` del sistema, sin `sudo` y sin tocar el resto del perfil.
  - Chromium y Electron: `honey_core::predilate` y la herramienta `honey-predilate` escriben copias de las fuentes TrueType estaticas con la dilatacion de Quartz en el propio contorno (la regla es proporcional al em, asi que vale para cualquier tamano). fontconfig las entrega solo a esos ejecutables mediante `prgname`. En Brave 159, con Inter y JetBrains Mono, la tinta en fondo claro pasa de 5620 a 6343 (Zen con Honey: 6555) y en fondo oscuro de 5979 a 6705 (6535), con anchos identicos. Limites: no afecta a las fuentes web, no aplica el tope de 0.3 px por encima de unos 46 px y omite fuentes variables, CFF y colecciones.
  - Editores (VSCodium, VS Code, Cursor, Antigravity): perfil propio para texto claro sobre fondo oscuro, calibrado con una captura de Antigravity en macOS. La dilatacion sube a 1.5 veces en la interfaz y a 2 veces en el codigo (tinta por caracter en em^2: 0.125 y 0.169, frente a 0.127 y 0.170 en macOS). `monospace` pasa a Menlo o DejaVu Sans Mono, del mismo origen, si estan instaladas. Con un tema claro el texto queda mas grueso que en macOS.
  - Corregido: al repetir `honey apps apply chromium`, fontconfig podia no ver las copias recien creadas y entregar otra fuente.
  - Zed: ademas de la escala de grises, usa las copias `Honey Editor` (Inter en la interfaz, Menlo o DejaVu Sans Mono en el codigo). Una fuente ya elegida se conserva y solo recibe el sufijo. `reset` lo deshace.
  - Escritorio oscuro: `honey apps apply desktop` define `HONEY_LIGHT_TEXT=1` para la sesion y el motor aplica a KDE y GTK la dilatacion de texto claro (1.5 veces, 2 en monoespaciadas). Se excluyen navegadores, suites ofimaticas y visores de documentos. Las aplicaciones de `honey apps apply flatpak` la reciben siempre. Sin la variable la salida es identica pixel a pixel.
  - Zed: `text_rendering_mode` en `grayscale`; sus franjas de color venian del modo subpixel propio.
  - Flatpak (Krita por defecto): antepone Honey a la FreeType del runtime con `LD_LIBRARY_PATH`, despues de comprobar que el runtime puede cargarla.
- Corregido `honey reset`: ejecutaba `flatpak override --user --reset` y borraba todos los permisos globales de Flatpak del usuario. Ahora retira solo los que anade Honey.
- Medido en Brave 159: `--font-render-hinting`, `--enable-font-antialiasing`, `--text-contrast` y `--text-gamma` no cambian ningun valor de tinta en Linux; las dos primeras ni siquiera figuran en los ejecutables de Brave, VSCodium y Antigravity.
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
- Nuevas herramientas: `examples/test_differential_parity.c` (contra FreeType 2.14.3, 0 fallos; ver mas abajo el recuento actual), `examples/qt_specimen.cpp` y `scripts/vm-testbed.sh`.
- Dilatacion de Quartz geometrica (`CGContextSetFontDilation`): cada borde del contorno se desplaza hacia fuera una distancia en pixeles de dispositivo (0.105 px a 16 px; ver mas abajo la regla por tamano) antes de rasterizar, en lugar de la ganancia multiplicativa sobre la cobertura. El contorno dilatado se guarda con precision de 1/4096 px para que la distancia no se cuantice a 1/64 px en los bordes alineados a los ejes. Reproduce el patron medido en macOS: los pixeles de borde parciales se oscurecen, no aparece halo claro alrededor del glifo y los ojos de 'e' y 'a' no se cierran. Avances y metricas no cambian.
- Calibracion con la metodologia de quartzFree (mismo motor con y sin suavizado): 'e' de 16 px gana +16.12% de energia de tinta (macOS Sequoia, Helvetica 16 pt: +16.06%). Prueba `test_quartz_dilation_matches_macos_measurement` con banda 15.5% a 16.7%.
- Fuentes Type 1 (PFA/PFB) y CFF sin contenedor sfnt: nuevo `honey_core::postscript`, que las convierte en memoria a OpenType/CFF al abrirlas (eexec, `seac`, flex, Multiple Master, cmap Unicode desde la Adobe Glyph List, codificacion Adobe, CFF con clave CID). Antes no se abrian: poppler dejaba en blanco el texto de los PDF con fuentes Type 1. Los 35 archivos `.t1` de urw-base35 coinciden con FreeType 2.14.3 en 629468 comprobaciones; el barrido de 461 archivos pasa de 35 fallos a 0. El CFF con clave CID aun no se ha validado con un documento real.
- Compatibilidad con Ghostscript: `FT_New_Library` respeta el gestor de memoria del cliente para los objetos `FT_Glyph` (Ghostscript los libera con el suyo y se producia un SIGSEGV), interfaz incremental (`FT_PARAM_TAG_INCREMENTAL`) para Type 1, Type 2 y TrueType, y `FT_LOAD_LINEAR_DESIGN`.
- `FT_Get_Name_Index` busca el nombre real del glifo; antes solo reconocia nombres `gNN` y devolvia 0 para el resto.
- Modo monocromo con las reglas de FreeType (centro del pixel y control de perdida de trazos): los acentos finos ya no desaparecen a tamanos pequenos.
- Dilatacion proporcional al tamano de fuente: `font_dilation_px` recibe el tamano en pixeles y devuelve `0.105 / 16` por em y por borde, con tope de 0.3 px, en lugar de 0.105 px fijos. A 16 px la salida no cambia; a 11 px baja a 0.072 px y a 48 px sube a 0.3 px. El valor queda entre dos mediciones publicadas de CoreGraphics para texto negro ([floem #1382](https://github.com/lapce/floem/pull/1382): 0.00585 por em; [ljos-ui #1147](https://github.com/hal-c2/ljos-ui/pull/1147): 0.0067 por em). Los objetos `FT_Glyph` guardan su tamano y `FT_Outline_Get_Bitmap`, que no recibe la cara, usa el del ultimo glifo cargado en el hilo. Limite conocido: macOS dilata mas el texto claro y la API de FreeType no informa del color. Evidencia: [comparativa](docs/issues/captura_dilatacion_por_tamano_comparativa.png).
- Validacion con Inter Variable instalada desde la interfaz de KDE (`kfontinst`) como fuente del sistema: sin pixeles cromaticos, pesos 300 a 900 por instancias con nombre, +9.9% de tinta frente a FreeType con hinting en fondo claro y +14.5% en fondo oscuro (Noto Sans: +11.6%). Evidencias: [comparativa](docs/issues/captura_inter_especimen_comparativa.png), [zoom 11 pt](docs/issues/captura_inter_zoom_11pt_comparativa.png), [ajustes de fuentes](docs/issues/captura_kde_inter_ajustes_fuentes.png).
- Port a GNOME (Fedora 44, GNOME Shell 50.6, GTK 4.22, Pango 1.57, WebKitGTK) en una segunda VM aislada; `scripts/vm-kde-testbed.sh` pasa a `scripts/vm-testbed.sh` con `HONEY_VM_DESKTOP=kde|gnome`. Evidencias: [Text Editor con emoji](docs/issues/captura_gnome_text_editor_emoji.png), [Ajustes (libadwaita)](docs/issues/captura_gnome_ajustes_libadwaita.png), [Epiphany](docs/issues/captura_gnome_epiphany_comparativa.png), [especimen Pango](docs/issues/captura_pango_especimen_comparativa.png).
- Nuevo `scripts/vm-testbed.sh symbols`: compara los simbolos `FT_` que importan todas las bibliotecas y binarios del sistema con los que exporta Honey. Fedora enlaza con `-z now`, asi que un simbolo ausente impide arrancar el programa. Se anadieron los que faltaban (WebKitGTK, poppler, Pillow, Ghostscript, ImageMagick): `FT_Bitmap_Init`, `FT_Bitmap_Embolden` (algoritmo exacto de FreeType), `FT_GlyphSlot_Own_Bitmap`, `FT_Outline_Check`, `FT_Request_Size` (todos los tipos de peticion), el stroker completo (`FT_Stroker_*`, `FT_Glyph_Stroke`, `FT_Glyph_StrokeBorder`, uniones redondas, biseladas y en inglete), `FT_Error_String`, `FT_Get/Set_MM_WeightVector` y `FT_Get_CMap_Format`.
- `FT_Load_Sfnt_Table` con etiqueta 0 devuelve el archivo de fuente completo, como FreeType. Gecko lo usa para enviar las fuentes web a WebRender; sin ello Zen y Firefox dejaban en blanco todo el texto con `@font-face`. `length` nulo carga la tabla entera.
- `FT_Reference_Face` y `FT_Done_Face` cuentan referencias; antes el primer `FT_Done_Face` liberaba una cara todavia en uso.
- `FT_Set_MM_Design_Coordinates`: lo importa QtWebEngine en Fedora 45 (enlazado con `-z now`) y su ausencia impedia arrancar sus aplicaciones. Como FreeType, devuelve `FT_Err_Invalid_Argument` en fuentes que no son Type 1 Multiple Master.
- Estado por `FT_Size`: `FT_New_Size`, `FT_Activate_Size` y `FT_Done_Size` reales. Skia comparte una cara entre varios tamanos y los alterna; con los stubs anteriores el texto de WebKitGTK salia mas pequeno y con huecos (518 px de ancho frente a 618 px con FreeType; ahora 617 px).
- `FT_Get_Advance` y `FT_Get_Advances` devuelven 16.16 salvo con `FT_LOAD_NO_SCALE`, como FreeType (HarfBuzz `hb-ft` y fontconfig).
- `face->stream` apunta a un stream de memoria sobre la fuente (fontconfig lee de ahi la propiedad `capability`); `FT_Get_Postscript_Name` sigue `sfnt_get_var_ps_name` para instancias y coordenadas arbitrarias y deja de perder memoria en cada llamada; `FT_Get_Font_Format` devuelve `CFF` para fuentes CFF/CFF2.
- API de glifos de color `COLR`/`CPAL` (`ftcolor.h`): paletas (`FT_Palette_Data_Get`, `FT_Palette_Select`), capas v0 y el grafo de pintura COLR v1 (`FT_Get_Color_Glyph_Paint`, `FT_Get_Paint`, `FT_Get_Paint_Layers`, `FT_Get_Colorline_Stops`, `FT_Get_Color_Glyph_ClipBox`), con `FT_FACE_FLAG_COLOR`. cairo, Skia y Qt recorren ese grafo con su propio renderizador; antes los emoji de Noto Color Emoji salian en blanco en GTK, Qt y el navegador. Los 4012 glifos con pintura son identicos a FreeType. Evidencias: [Pango](docs/issues/captura_emoji_colrv1_pango_comparativa.png), [Qt](docs/issues/captura_emoji_colrv1_qt_comparativa.png).
- `honey install-system` reemplaza la biblioteca de forma atomica (copia temporal y `rename`). Sobrescribir en sitio con `cp` cambiaba el codigo de una biblioteca ya mapeada y provocaba SIGSEGV en plasmashell, Dolphin y kioworker al instalar; reproducido en la VM con 7 volcados de memoria frente a 0 con el reemplazo atomico.
- Se elimina el refuerzo de 1.15x del perfil `gnome`: GNOME 47+ renderiza a escala nativa y el refuerzo daba +18.55% de tinta frente al +16.06% de macOS. Ahora todos los perfiles usan la dilatacion calibrada (+16.12%).
- La propiedad del bitmap del slot y `FT_Outline_New`/`FT_Outline_Done` usan `calloc`/`free` (antes `FT_Outline_Done` liberaba con una longitud distinta de la reservada).
- Paridad diferencial ampliada a 14113 comprobaciones en KDE y 9489 en GNOME, sin fallos y sin errores en valgrind. FreeType 2.14.3 falla con un puntero nulo en `FT_Get_MM_WeightVector` sobre fuentes CFF2 (Cantarell VF); el harness solo consulta la referencia en fuentes TrueType.
- Pantallas de inicio de sesion validadas con Honey instalado en el sistema y comparadas con un arranque con FreeType en la misma configuracion: SDDM 0.21 con el tema Breeze (`sddm-greeter-qt6` y su KWin) y GDM 50 (el gnome-shell del greeter, usuario dinamico `gdm-greeter`). Mismo aspecto, mismos errores en el journal (ninguno relacionado con fuentes), 0 volcados e inicio de sesion completo hasta Plasma y GNOME Shell. Evidencias: [SDDM](docs/issues/captura_sddm_freetype_vs_honey.png), [GDM](docs/issues/captura_gdm_freetype_vs_honey.png).
- Texto de Qt Quick sin subpixel RGB: el greeter de SDDM y plasmashell dibujaban el texto con campos de distancia de Qt y shader subpixel (bordes de color identicos con FreeType y con Honey; el rasterizador no intervenia). `honey install-system` instala `/etc/environment.d/90-honey-grayscale.conf` y `/etc/sddm.conf.d/zz-honey-grayscale.conf` (conservando el `GreeterEnvironment` de la distribucion) con `QML_DISABLE_DISTANCEFIELD=1` y `QSG_DISTANCEFIELD_ANTIALIASING=gray`: Qt Quick pide los glifos a Honey y salen en escala de grises con la dilatacion de Quartz. `honey apply` exporta las mismas variables en la sesion del usuario y `restore-system` las retira. Pixeles con borde de color: 171 a 0 en el greeter y 374 a 0 en el reloj del panel. Evidencia: [antes y despues](docs/issues/captura_qtquick_subpixel_rgb_antes_despues.png).
- Nuevo `examples/pango_specimen.c`: la pagina del especimen Qt dibujada con Pango y cairo-ft, la ruta de GTK 4, libadwaita y GNOME Shell.
- Nuevo `NOTICE` con la atribucion a The FreeType Project de las rutinas que siguen sus algoritmos.
- `examples/quartz_ink_probe.c`: imprime la matriz de pixeles de un glifo en la notacion de quartzFree y su energia de tinta. `examples/qt_specimen.cpp` acepta `HONEY_SPECIMEN_FAMILY` para cambiar de familia.
- Latencia de renderizado medida con el nuevo `examples/bench_latency.c` (FreeType y Honey cargados con `dlopen` en el mismo proceso) y corregida:
  - La cara analizada (`HoneyFace`) se guarda en el contexto en lugar de reanalizar la fuente en cada llamada: `FT_Get_Char_Index`, `FT_Get_Advance` y `FT_Get_Kerning` pasan de ~500 ns (30-85 veces FreeType) a 14-69 ns.
  - `FT_New_Face` proyecta el archivo con `mmap` y `FT_New_Memory_Face` usa el bufer del cliente sin copiarlo, como exige FreeType: abrir Noto Color Emoji pasa de 1.1 ms a menos que FreeType.
  - Tabla `kern` (formato 0) cargada una vez con la semantica de `ttkern.c` (busqueda binaria si los pares estan ordenados, subtablas de sustitucion) y los tres modos de `FT_Get_Kerning` (`DEFAULT` con el ajuste por debajo de 25 ppem, `UNFITTED`, `UNSCALED`). `FT_FACE_FLAG_KERNING` solo se activa si existe esa tabla, como en FreeType.
  - `FT_MulFix` redondea como la version de 64 bits de FreeType (antes diferia en 1 unidad con productos negativos).
  - `FT_Get_First_Char` devuelve U+0000 cuando la fuente lo mapea, y `FT_Get_Next_Char` usa un mapa de caracteres ordenado en lugar de probar cada codigo: `fc-cache -f` pasa de 8.6 s (GNOME, 97 fuentes) y 26.4 s (KDE, 191 fuentes) a 1.12 s y 1.25 s, igual que FreeType.
  - Rasterizador y dilatacion sin llamadas a libm (`floor`, `ceil`, `round` e `hypot` exactos en linea, nuevo `honey_core::fastmath`), buferes de contorno reutilizados y vectores unitarios calculados una sola vez por borde. Salida identica pixel a pixel (hash de 69864 bitmaps sin cambios).
  - Resultado de extremo a extremo: primer pintado de una pagina de 300 lineas con Pango igual o mas rapido que FreeType (Cantarell 13: 63 ms frente a 92 ms) y con Qt a 2-4% de FreeType. `fc-query` identico a FreeType en las 191 fuentes de KDE y las 36 de GNOME; paridad diferencial 14151/0 (KDE) y 9515/0 (GNOME), sin errores en valgrind.
- Cargador TrueType propio (`honey_core::ttglyf`) que replica `ttgload.c` sin hinting: puntos y etiquetas crudos de `glyf`, glifos compuestos (transformaciones, desplazamientos escalados con `FT_MulFix`, emparejamiento de puntos), puntos fantasma, `HIGH_PRECISION` por debajo de 24 ppem y `FT_OUTLINE_OVERLAP`. Variaciones con la aritmetica de `ttgxvar.c`: tuplas de `gvar`, puntos y deltas empaquetados, IUP, normalizacion con `avar` v1 y avances con `HVAR` (ItemVariationStore). La bandera `FT_FACE_FLAG_VARIATION` sigue las reglas de `ftmm.c`.
- CFF y CFF2 con el redondeo del motor CF2 de FreeType sin hinting (puntos reducidos a unidades enteras y escalados con `FT_MulFix`, `lineTo` de longitud cero descartados, punto de cierre eliminado), `REVERSE_FILL` y avance de `hmtx`/`HVAR`.
- Banderas de cara y de estilo como FreeType: `HINTER`, `GLYPH_NAMES` (`post` distinta de 3.0 o CFF no CID), `VERTICAL` (`vhea` y `vmtx`); cursiva y negrita desde `fsSelection` o, si no hay OS/2, desde `macStyle`. Metricas del slot sin ajuste a la rejilla con `FT_LOAD_NO_HINTING`/`NO_SCALE`.
- `FT_Get_Advance` con la ruta rapida de FreeType (`hmtx` + `HVAR`, `FT_MulDiv`) y su recaida en `FT_Load_Glyph` para instancias con nombre y variaciones mientras `HVAR` no se ha usado.
- Segunda pasada de latencia, con salida identica byte a byte (898014 bitmaps, contornos, avances e indices de 461 fuentes) y sin tocar la tolerancia de aplanado ni la dilatacion calibrada:
  - `PathRasterizer`: el contorno se acumula directamente, sin lista intermedia de segmentos. Aristas sin saltos dificiles de predecir, ruta directa para astas verticales, subdivision de curvas cuadraticas por tabla de umbrales exactos y bloques de celdas vacias omitidos al integrar la mascara.
  - Dilatacion de Quartz con las raices y divisiones en pares SSE2 y sin operaciones modulo por punto.
  - `FT_Get_Char_Index` con cache directa de 256 entradas por cara (44 ns a 3 ns), `hmtx` resuelta una vez al abrir (`FT_Get_Advance`, 28 ns a 13 ns) y un unico analisis de la fuente en `FT_New_Face` (antes cuatro, mas otro en el primer uso).
  - Nuevo `examples/render_hash.c` para comprobar que una optimizacion no cambia ningun pixel. `examples/bench_latency.c` toma el mejor de siete turnos alternos.
  - `examples/test_differential_parity.c` y `examples/sweep_all_fonts.c` deben ejecutarse sin `FREETYPE_PROPERTIES`: con `no-stem-darkening=0` la FreeType de referencia engrosa los contornos CFF y aparecen fallos falsos.
- Nuevo `examples/sweep_all_fonts.c`: compara FreeType y Honey glifo a glifo en todas las fuentes del sistema (avances, metricas, puntos, contornos, coordenadas, `NO_SCALE`, `FT_Get_Advance`, instancias con nombre y tamano del bitmap) a 9, 13 y 24 px. KDE: 191 archivos, 231 caras, 737907 cargas, 5330348 comprobaciones, 0 fallos (antes de este cargador: 1086126 fallos sobre 2.63 millones).
- Stroker: las uniones interiores siguen `ft_stroker_inside` (interseccion solo entre dos rectas suficientemente largas; si no, union recta que deja el pequeno bucle que el relleno non-zero entinta) y las curvas se subdividen como en FreeType antes de desplazarlas (conicas de mas de 30 grados, cubicas de mas de 22.5 grados). Tinta del borde interior de 'e': 17.2 frente a 18.7 de FreeType; ahora 18.7. 'V' biselada: 79.3 frente a 80.6; ahora 80.6.
- Latencia: el renderizado reutiliza por hilo el contorno, el acumulador y los puntos dilatados, y la cobertura gris se escribe directamente en el bitmap del slot; el cargador TrueType entrega sus buferes sin copiarlos. Con Noto Sans, en la VM fijada a una CPU y tomando el mejor de 7: carga de 1230 ns a 530 ns por glifo (FreeType: 540 ns) y carga mas renderizado de 5.1 a 4.0 us a 13 px (FreeType: 2.1 us; la diferencia restante corresponde a la dilatacion de Quartz y a la cobertura analitica exacta). `fc-cache -f`: 1.17 s frente a 1.15 s de FreeType; `fc-query` identico en las 191 fuentes. Paridad diferencial 14151/0, valgrind sin errores, 0 volcados tras instalar y reiniciar la sesion de Plasma.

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
