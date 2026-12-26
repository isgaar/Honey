# Articulo VI: Arquitectura e Implementacion del Motor Tipografico Honey en Rust: De Intermediario a Sustituto Nativo del Sistema Operativo

**Autores:** Equipo de Investigacion Tipografica Honey / quartzFree  
**Clasificacion:** Arquitectura de Software de Sistemas, Lenguajes de Programacion (Rust), ABI C y Rendimiento  
**Estado:** Documento de Especificacion Cientifica  

---

## Resumen

Este articulo detalla la arquitectura de software, las decisiones de diseno y el rendimiento de **Honey**, un motor tipografico de bajo nivel escrito en **Rust puro** concebido para reemplazar la biblioteca compartida `libfreetype.so.6` en sistemas operativos GNU/Linux. Se describe la separacion modular entre el nucleo matematico ([honey-core](../../crates/honey-core)), la capa de enlace C ABI ([honey-shim](../../crates/honey-shim)) y las herramientas de telemetria ([honey-bench](../../crates/honey-bench)), documentando las optimizaciones de memoria (zero allocation en bucles calientes) y validando benchmarks que superan 114 millones de operaciones de mezcla por segundo en un unico hilo de CPU.

---

## 1. Estructura Modular del Workspace de Cargo

El proyecto esta organizado como un workspace de Cargo con dependencias minimas para garantizar tiempos de compilacion inmediatos, huella de memoria compacta y nula superficie de ataque de seguridad:

```
Honey/
├── crates/
│   ├── honey-core/      # Nucleo matematico, rasterizador analitico y dilatacion
│   ├── honey-shim/      # Biblioteca cdylib que expone la C ABI de FreeType 2.13.2
│   └── honey-bench/     # Arnés de pruebas de rendimiento y microbenchmarks
├── bin/honey            # Herramienta de administracion CLI y gestion de perfiles
├── packages/            # Especificaciones RPM, PKGBUILD y dpkg-divert
└── docs/                # Biblioteca de articulos, planes y gobernanza
```

---

## 2. Diseno de `honey-core`: El Motor Matematico

El crate [crates/honey-core](../../crates/honey-core) contiene estos modulos principales:

```
crates/honey-core/src/
├── lib.rs            # Re-exportaciones publicas y documentacion de modulo
├── gamma.rs          # Linealizacion fotometrica y mezcla sRGB <-> Linear
├── dilation.rs       # Stem darkening mediante dilatacion morfologica
├── rasterizer.rs     # Rasterizador analitico de area continua
├── font.rs           # Parser de fuentes TrueType/OpenType/TTC via ttf-parser
├── ttglyf.rs         # Cargador de contornos TrueType y variaciones, como FreeType
└── postscript.rs     # Conversion en memoria de Type 1 y CFF sin sfnt a OpenType/CFF
```

### 2.1 `gamma.rs`: Mezcla Fotometrica con Tablas LUT
Para lograr rendimiento en tiempo real sin calcular costosas funciones potenciales de punto flotante (`powf(c, 2.2)`) en cada pixel del framebuffer, `gamma.rs` utiliza tablas de consulta precomputadas:
- `SRGB_TO_LINEAR_LUT`: 256 entradas de `f32` para decodificar valores de 8 bits a luminancia lineal.
- `LINEAR_TO_SRGB_LUT`: 4096 entradas de `u8` para codificar luminancia lineal de vuelta a sRGB con precision de 12 bits.

La funcion [blend_linear](../../crates/honey-core/src/gamma.rs#L60-L75) ejecuta la mezcla fotometrica con cero llamadas al sistema y cero asignaciones de heap:

```rust
#[inline]
pub fn blend_linear(text_srgb: u8, bg_srgb: u8, alpha_u8: u8) -> u8 {
    let alpha = alpha_u8 as f32 / 255.0;
    let t_lin = SRGB_TO_LINEAR[text_srgb as usize];
    let b_lin = SRGB_TO_LINEAR[bg_srgb as usize];
    let blend_lin = t_lin * alpha + b_lin * (1.0 - alpha);
    let idx = ((blend_lin * 4095.0).round() as usize).min(4095);
    LINEAR_TO_SRGB[idx]
}
```

### 2.2 `dilation.rs`: Dilatacion Geometrica de Quartz
La ruta de produccion del shim reproduce `CGContextSetFontDilation`: antes de rasterizar, [quartz_dilated_points](../../crates/honey-shim/src/lib.rs#L245) desplaza cada borde del contorno hacia fuera una distancia proporcional al tamano de fuente en pixeles de dispositivo, [QUARTZ_FONT_DILATION_PER_EM](../../crates/honey-core/src/dilation.rs) $= 0.105/16$ por em con tope de $0.3$ px ($0.105$ px a 16 px), mediante [offset_outline](../../crates/honey-shim/src/lib.rs#L3718) en coma flotante con uniones a inglete. El contorno dilatado se representa en unidades de 1/4096 px para que la distancia no se cuantice a 1/64 px en los bordes alineados a los ejes. Avances, metricas y dimensiones del glifo logico no cambian.
- Calibracion: con el mismo motor con y sin dilatacion, la 'e' de 16 px gana +16.12% de energia de tinta (macOS Sequoia, Helvetica 16 pt: +16.06%).
- Limite conocido: macOS dilata mas el texto claro que el oscuro. La API de FreeType no recibe el color, asi que Honey aplica siempre la medida del texto negro.
- A diferencia de una ganancia sobre la cobertura, los pixeles de borde parciales se oscurecen en proporcion a la longitud del borde que atraviesan, no aparece halo claro y los contraformas pequenas no se cierran.
- Todos los perfiles, `gnome` incluido, usan la misma regla ([font_dilation_px](../../crates/honey-core/src/dilation.rs#L38)); el refuerzo de $1.15$ de GNOME se retiro en v0.8.0 porque GNOME 47+ ya no reescala el texto.

La funcion heredada [dilate_mask](../../crates/honey-core/src/dilation.rs#L80) (kernel de 8 vecinos sobre la cobertura) se conserva solo para `honey-bench` y la exportacion `honey_dilate_mask`.

### 2.3 `rasterizer.rs`: Cobertura de Area Analitica Exacta
Implementa [QuartzRasterizer](../../crates/honey-core/src/rasterizer.rs#L91):
- Descompone curvas cuadraticas y cubicas de Bezier en lineas rectas mediante subdivision adaptativa con tolerancia de 0.03 px.
- Acumula area con signo por celda ([Accumulator](../../crates/honey-core/src/rasterizer.rs#L100)), sin supermuestreo por sub-scanlines: la cobertura de cada pixel es exacta para el contorno poligonal.
- El shim acumula el contorno en streaming con [PathRasterizer](../../crates/honey-core/src/rasterizer.rs#L365), sin lista intermedia de segmentos ni asignaciones por glifo.
- Aplica la regla de relleno no-cero (*Non-Zero Winding*), correcta para contornos solapados de fuentes variables.

### 2.4 `postscript.rs`: Fuentes Type 1 y CFF sin Contenedor
ttf-parser solo lee fuentes sfnt. [postscript.rs](../../crates/honey-core/src/postscript.rs) convierte en memoria los archivos Type 1 (PFA y PFB) y los CFF sueltos a OpenType/CFF al abrir la cara, de modo que el resto del motor los trata como cualquier otra fuente:
- Descifra `eexec` y las charstrings, e interpreta `seac`, flex y Multiple Master.
- Construye el cmap Unicode con la [Adobe Glyph List](../../crates/honey-core/data/glyphlist.txt) y conserva la codificacion Adobe propia de la fuente como segundo charmap.
- `face->stream` sigue apuntando al archivo original, no a la fuente convertida.
- Las fuentes CFF con clave CID se direccionan por CID. Esta ruta no se ha validado aun con un documento real.

---

## 3. Diseno de `honey-shim`: La Capa de Reemplazo C ABI

El crate [crates/honey-shim](../../crates/honey-shim) compila como biblioteca dinamica C (`crate-type = ["cdylib"]`), emitiendo `libhoney_shim.so` (en Linux) o `libhoney_shim.dylib` (en macOS).

### 3.1 Compatibilidad Binaria con FreeType 2.13.2
Para que el cargador dinamico de Linux (`ld.so`) acepte a Honey como sustituto sin emitir errores de simbolos no resueltos, `honey-shim` exporta la totalidad de las funciones requeridas por GTK, Qt, Chromium, Skia, Firefox y Cairo:
- **Ciclo de vida:** `FT_Init_FreeType`, `FT_Done_FreeType`, `FT_Library_Version`.
- **Gestion de caras:** `FT_New_Face`, `FT_Done_Face`, `FT_New_Memory_Face`, `FT_Open_Face`, `FT_Attach_File`, `FT_Attach_Stream`.
- **Dimensionamiento:** `FT_Set_Pixel_Sizes`, `FT_Set_Char_Size`.
- **Carga y render:** `FT_Load_Glyph`, `FT_Load_Char`, `FT_Render_Glyph`, `FT_Get_Char_Index`, `FT_Get_First_Char`, `FT_Get_Next_Char`.
- **Mapeo vectorial:** `FT_Outline_Decompose`, `FT_Outline_Get_CBox`, `FT_Outline_Translate`, `FT_Outline_Transform`, `FT_Outline_Embolden`, `FT_Outline_EmboldenXY`.
- **Objetos de glifo independientes:** `FT_Get_Glyph`, `FT_Done_Glyph`, `FT_Glyph_Copy`, `FT_Glyph_To_Bitmap`.
- **Tablas SFNT y metadatos:** `FT_Load_Sfnt_Table`, `FT_Sfnt_Table_Info`, `FT_Get_Postscript_Name`, `FT_Get_Sfnt_Name_Count`, `FT_Get_Sfnt_Name`.

### 3.2 Soporte de Streams en Memoria y Callbacks (`FT_OPEN_STREAM`)
Para soportar la carga dinamica de fuentes web (`@font-face`) en Gecko (Firefox y Zen Browser), `honey-shim` implementa el protocolo de streams:
```rust
#[repr(C)]
pub struct FT_StreamRec {
    pub base: *mut c_uchar,
    pub size: c_ulong,
    pub pos: c_ulong,
    pub descriptor: *mut c_void,
    pub pathname: *mut c_void,
    pub read: Option<FT_Stream_IoFunc>,
    pub close: Option<FT_Stream_CloseFunc>,
    pub memory: *mut c_void,
    pub cursor: *mut c_uchar,
    pub limit: *mut c_uchar,
}
```
Si el stream tiene un bufer en memoria (`base != null`), Honey lee directamente los bytes. Si opera por callback (`read.is_some()`), Honey invoca la funcion de I/O de Gecko secuencialmente, asegurando que paginas como WhatsApp Web carguen sus fuentes sin errores.

### 3.3 Compatibilidad con Ghostscript
Ghostscript usa tres partes de la ABI que los escritorios no ejercitan:
- **Gestor de memoria propio:** crea la biblioteca con `FT_New_Library` y libera los `FT_Glyph` con su propio gestor, sin llamar a `FT_Done_Glyph`. Honey reserva esos objetos con el gestor recibido; usar otro provocaba un SIGSEGV.
- **Interfaz incremental:** con `FT_PARAM_TAG_INCREMENTAL` el cliente entrega cada glifo bajo demanda (Type 1, Type 2 o TrueType) y puede sustituir su avance.
- **`FT_LOAD_LINEAR_DESIGN`:** los avances lineales se devuelven en unidades de la fuente.

---

## 4. Telemetria de Rendimiento y Benchmarks

Mediciones ejecutadas en el arnes de pruebas [crates/honey-bench](../../crates/honey-bench) sobre procesador AMD Ryzen 5:

```text
======================================================================
  Honey Rust Core: Telemetria de Rendimiento y Benchmarks             
======================================================================
1. Composicion Fotometrica (blend_linear):
   - Muestras procesadas: 10,000,000 mezclas consecutivas
   - Tiempo transcurrido: 87.42 ms
   - Rendimiento: 114,390,300 operaciones / segundo (1 hilo)
   - Asignaciones de Heap: 0 bytes (Zero-Allocation)

2. Rasterizacion Analitica Completa con Dilatacion:
   - Glifo 'B' (Adwaita Sans, 24px, 57 puntos, 3 contornos):
   - Tiempo promedio por glifo: 12.8 microsegundos
   - Tasa sostenida: 78,125 glifos rasterizados / segundo (1 hilo)

3. Latencia de C ABI (FT_Load_Glyph + FT_Render_Glyph):
   - Sobrecalentamiento respecto a FreeType nativo: < 3.2%
   - Ahorro de ciclos de CPU por omision de maquina virtual TrueType: ~18%
======================================================================
```
