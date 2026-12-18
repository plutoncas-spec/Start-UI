//! Renderizado GPU (EGL + GLES2) para el frame del core en H700.
//! Usa libloading para evitar dependencia C directa. Fallback: fbdev CPU.

use std::ffi::{c_char, c_void, CString};
use std::fs;
use std::ptr;

use libloading::Library;

use crate::options::shader_preset::{ShaderParam, ShaderPreset, MAX_SHADER_PASSES};

type Ptr = *mut c_void;
type EGLint = i32;
type EGLuint = u32;
type EGLBoolean = u32;
type GLenum = u32;
type GLuint = u32;
type GLint = i32;
type GLsizei = i32;
type GLfloat = f32;

const EGL_DEFAULT_DISPLAY: Ptr = ptr::null_mut();
const EGL_NO_CONTEXT: Ptr = ptr::null_mut();
const EGL_NO_SURFACE: Ptr = ptr::null_mut();
const EGL_NO_DISPLAY: Ptr = ptr::null_mut();
const EGL_FALSE: EGLBoolean = 0;
const EGL_SURFACE_TYPE: EGLint = 0x3033;
const EGL_WINDOW_BIT: EGLint = 0x0004;
const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
const EGL_OPENGL_ES2_BIT: EGLint = 0x0004;
const EGL_RED_SIZE: EGLint = 0x3024;
const EGL_GREEN_SIZE: EGLint = 0x3023;
const EGL_BLUE_SIZE: EGLint = 0x3022;
const EGL_ALPHA_SIZE: EGLint = 0x3021;
const EGL_NONE: EGLint = 0x3038;
const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;
const EGL_OPENGL_ES_API: EGLuint = 0x30A0;
const EGL_WIDTH: EGLint = 0x3057;
const EGL_HEIGHT: EGLint = 0x3056;

const GL_COLOR_BUFFER_BIT: GLenum = 0x4000;
const GL_TRIANGLE_STRIP: GLenum = 0x0005;
const GL_FLOAT: GLenum = 0x1406;
const GL_FALSE: u8 = 0;
const GL_TEXTURE_2D: GLenum = 0x0DE1;
const GL_TEXTURE0: GLenum = 0x84C0;
const GL_RGBA: GLenum = 0x1908;
const GL_UNSIGNED_BYTE: GLenum = 0x1401;
const GL_TEXTURE_MIN_FILTER: GLenum = 0x2801;
const GL_TEXTURE_MAG_FILTER: GLenum = 0x2800;
const GL_NEAREST: GLint = 0x2600;
const GL_CLAMP_TO_EDGE: GLint = 0x812F;
const GL_TEXTURE_WRAP_S: GLenum = 0x2802;
const GL_TEXTURE_WRAP_T: GLenum = 0x2803;
const GL_VERTEX_SHADER: GLenum = 0x8B31;
/// Offset en bytes del atributo UV dentro de cada vértice (posición
/// `x,y` primero: 2 floats × 4 bytes). Con 0 se muestrea la posición
/// como UV y la imagen sale apelotonada en una esquina con los bordes
/// clampeados estirados por el resto de la pantalla.
const UV_ATTRIB_OFFSET: usize = 8;

const GL_FRAGMENT_SHADER: GLenum = 0x8B30;
const GL_COMPILE_STATUS: GLenum = 0x8B81;
const GL_LINK_STATUS: GLenum = 0x8B82;
const GL_ARRAY_BUFFER: GLenum = 0x8892;
const GL_STATIC_DRAW: GLenum = 0x88E4;
const GL_FRAMEBUFFER: GLenum = 0x8D40;
const GL_COLOR_ATTACHMENT0: GLenum = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: GLenum = 0x8CD5;
const GL_LINEAR: GLint = 0x2601;
const GL_BLEND: GLenum = 0x0BE2;
const GL_SRC_ALPHA: GLenum = 0x0302;
const GL_ONE_MINUS_SRC_ALPHA: GLenum = 0x0303;
/// Límite de textura intermedia en el Mali del H700.
const MAX_SHADER_TEXTURE: u32 = 2048;
/// Modos de `Frontend > Screen Effect` (0=None, 1=Grid, 2=LCD3x, 3=Dot).
pub const MAX_SCREEN_EFFECT: u8 = 3;

/// Ancla un modo de efecto de pantalla al rango soportado `0..=3`.
pub fn clamp_screen_effect(effect: u8) -> u8 {
    effect.min(MAX_SCREEN_EFFECT)
}

/// Intervalo de swap EGL para un fps nominal dado, el modo `core_sync` y
/// el `tag` del sistema: cores sub-60 Hz (PAL 50 Hz) van con intervalo 0
/// para que la cadencia exacta la gobierne el `sleep` del Pacer sin
/// cuantizarse al grid de 60 Hz del panel; PS con Core Sync `Auto`
/// también, porque su periodo nominal (59,94 Hz) no encaja en el grid de
/// 59,155 Hz y bloquear en el panel reintroduciría la cadencia de panel
/// que el Pacer ya evita. El resto queda vsync-locked (1) como hasta
/// ahora.
///
/// Con intervalo 0 no hay doble espera: la sesión pone el margen de fase
/// del Pacer a cero y su `sleep` cubre `periodo - trabajo`, así que el
/// swap retorna al instante sin sumar otra espera. Tampoco añade tearing
/// evitable: en el H700 `eglSwapInterval(1)` ya se comporta como
/// no-op/triple-buffer (el `present` medido con interval 1 cae a
/// ~825 µs en PS), de modo que el intervalo 0 solo hace explícito el
/// ritmo que el Pacer gobernaba de facto.
pub(crate) fn swap_interval_for_fps(fps: f64, core_sync: u8, tag: &str) -> i32 {
    let sub60 = fps.is_finite() && fps > 1.0 && fps < 55.0;
    let ps_auto = core_sync == crate::pacer::CORE_SYNC_AUTO && crate::pacer::is_ps_tag(tag);
    if sub60 || ps_auto {
        0
    } else {
        1
    }
}

/// Píldora inferior lista para subir: `(BGRA, ancho, alto, x, y, id)`.
pub type ScreenshotPill<'a> = (&'a [u8], u32, u32, u32, u32, u64);

/// Overlay RGBA en coordenadas del panel, recortado a su rectángulo.
/// Los bytes ya vienen en orden B,G,R,A porque el shader base invierte R/B.
pub struct OsdOverlay<'a> {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub rgba: &'a [u8],
}

#[repr(C)]
struct FbdevWindow {
    width: u16,
    height: u16,
}

/// Programa GLES2 de un pase. Todas las ubicaciones y valores se resuelven al
/// seleccionar el shader: dentro del bucle de frame sólo se suben uniformes.
struct ShaderProgram {
    program: GLuint,
    output_size: GLint,
    texture_size: GLint,
    input_size: GLint,
    orig_texture_size: GLint,
    orig_input_size: GLint,
    frame_direction: GLint,
    frame_count: GLint,
    frame_count_int: bool,
    bright: GLint,
    temp: GLint,
    saturation: GLint,
    contrast: GLint,
    /// `(nombre, ubicación, valor actual)` de cada `#pragma parameter`.
    params: Vec<(String, GLint, f32)>,
    a_pos: GLint,
    a_uv: GLint,
    scale: u32,
    scale_type: u32,
}

/// Vertex del pase final interno: replica el flip Y de `default.glsl` de
/// NextUI en el vertex shader. Es la única inversión de todo el pipeline.
const FINAL_PASS_VS: &[u8] = b"attribute vec2 aPosition;attribute vec2 aTexCoord;varying vec2 vTexCoord;void main(){vTexCoord=vec2(aTexCoord.x,1.0-aTexCoord.y);gl_Position=vec4(aPosition,0.0,1.0);}\0";
const FINAL_PASS_FS: &[u8] = b"#ifdef GL_FRAGMENT_PRECISION_HIGH\nprecision highp float;\n#else\nprecision mediump float;\n#endif\nvarying vec2 vTexCoord;uniform sampler2D uTex;void main(){gl_FragColor=texture2D(uTex,vTexCoord);}\0";

/// Cadena aislada con FBOs propias (hasta 3 pases de usuario). Invariante de
/// dominios de NextUI: todo pase de usuario renderiza a su FBO sin flip y
/// conserva el dominio (`v=0` = fila superior del juego, como en la textura
/// subida); el pase final interno absorbe la única inversión al presentar.
struct ShaderChain {
    passes: Vec<ShaderProgram>,
    fbos: Vec<GLuint>,
    textures: Vec<GLuint>,
    /// Tamaño ya asignado de cada FBO; evita reallocaciones por frame.
    sizes: Vec<(u32, u32)>,
    /// Programa de presentación final (flip Y) + sus ubicaciones.
    final_program: GLuint,
    final_a_pos: GLint,
    final_a_uv: GLint,
    final_tex: GLint,
    frame_count: u32,
}

#[allow(dead_code)]
pub struct Gpu {
    _egl: Library,
    _gles: Library,
    display: Ptr,
    surface: Ptr,
    context: Ptr,
    win: Box<FbdevWindow>,
    pub w: u32,
    pub h: u32,
    tex: GLuint,
    tex_w: u32,
    tex_h: u32,
    /// Segunda textura: OSD compuesto en GPU, sin escalar el frame dos veces.
    osd_tex: GLuint,
    osd_tex_w: u32,
    osd_tex_h: u32,
    /// Identidad del contenido ya residente en `osd_tex` (hash FNV del
    /// RGBA + geometría): si el overlay visible no cambia, no se re-sube
    /// en cada frame (la píldora superior dura 3 s en pantalla).
    osd_tex_hash: u64,
    osd_tex_x: u32,
    osd_tex_y: u32,
    /// Textura dedicada del bezel (slot separado del OSD: subida única
    /// por selección, nunca por frame).
    bezel_tex: GLuint,
    bezel_tex_w: u32,
    bezel_tex_h: u32,
    /// Identidad de la imagen ya subida (`0` = ninguna).
    bezel_id: u64,
    /// Si hay bezel activo dibujado tras el juego y antes del OSD.
    bezel_active: bool,
    /// Textura dedicada de la píldora inferior (captura), separada del
    /// OSD superior para no re-subir al alternar píldoras.
    pill_tex: GLuint,
    pill_tex_w: u32,
    pill_tex_h: u32,
    pill_id: u64,
    pill_active: bool,
    pill_x: u32,
    pill_y: u32,
    prog: GLuint,
    a_pos: GLint,
    a_uv: GLint,
    u_tex: GLint,
    u_effect: GLint,
    u_src_size: GLint,
    u_dst_size: GLint,
    u_dst_origin: GLint,
    u_temp: GLint,
    u_saturation: GLint,
    u_contrast: GLint,
    u_bright: GLint,
    /// 1.0 solo durante `draw_osd_quad`: el shader emite el alfa de la textura.
    u_osd_alpha: GLint,
    /// -1.0 = warm, 0.0 = neutral, 1.0 = cool.
    temp: f32,
    /// Saturation boost `0.0..=0.6` (step/9*0.6) and contrast boost
    /// `0.0..=0.2` (step/9*0.2); both 0 = neutral.
    saturation: f32,
    contrast: f32,
    /// Modo de escalado elegido en `Frontend` (1 = Aspect, el histórico).
    front_scaling: u8,
    /// Screen Effect: 0 None, 1 Grid, 2 LCD3x, 3 Dot
    /// (ver `clamp_screen_effect`).
    front_effect: u8,
    /// Intervalo de swap EGL activo (1 = vsync-locked; 0 = pacing por
    /// sleep para cores sub-60 Hz, ver `swap_interval_for_fps`).
    swap_interval: i32,
    vbo: GLuint,
    /// Últimos vértices subidos a `vbo` por [`ensure_quad_vbo`]: si el
    /// quad nuevo es idéntico, se omite la re-subida (`glBufferData`).
    /// `None` fuerza la primera subida. Es la única caché del buffer:
    /// todo camino que escribe en `vbo` pasa por el helper, así que un
    /// quad del OSD/bezel/píldora entre frames invalida la igualdad
    /// por comparación y el quad del juego se re-sube correctamente.
    last_quad_vertices: Option<[f32; 16]>,
    /// `None` = camino histórico exacto, sin coste extra por frame.
    shader: Option<ShaderChain>,
    // EGL
    egl_get_display: unsafe extern "C" fn(Ptr) -> Ptr,
    egl_initialize: unsafe extern "C" fn(Ptr, *mut EGLint, *mut EGLint) -> EGLBoolean,
    egl_bind_api: unsafe extern "C" fn(EGLuint) -> EGLBoolean,
    egl_choose_config:
        unsafe extern "C" fn(Ptr, *const EGLint, *mut Ptr, EGLint, *mut EGLint) -> EGLBoolean,
    egl_create_window_surface: unsafe extern "C" fn(Ptr, Ptr, Ptr, *const EGLint) -> Ptr,
    egl_create_context: unsafe extern "C" fn(Ptr, Ptr, Ptr, *const EGLint) -> Ptr,
    egl_make_current: unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr) -> EGLBoolean,
    egl_swap_buffers: unsafe extern "C" fn(Ptr, Ptr) -> EGLBoolean,
    egl_swap_interval: unsafe extern "C" fn(Ptr, EGLint) -> EGLBoolean,
    egl_query_surface: unsafe extern "C" fn(Ptr, Ptr, EGLint, *mut EGLint) -> EGLBoolean,
    egl_terminate: unsafe extern "C" fn(Ptr) -> EGLBoolean,
    // GL
    gl_viewport: unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei),
    gl_clear_color: unsafe extern "C" fn(GLfloat, GLfloat, GLfloat, GLfloat),
    gl_clear: unsafe extern "C" fn(GLenum),
    gl_gen_textures: unsafe extern "C" fn(GLsizei, *mut GLuint),
    gl_bind_texture: unsafe extern "C" fn(GLenum, GLuint),
    gl_tex_parameteri: unsafe extern "C" fn(GLenum, GLenum, GLint),
    gl_tex_image_2d: unsafe extern "C" fn(
        GLenum,
        GLint,
        GLint,
        GLsizei,
        GLsizei,
        GLint,
        GLenum,
        GLenum,
        *const c_void,
    ),
    gl_tex_sub_image_2d: unsafe extern "C" fn(
        GLenum,
        GLint,
        GLint,
        GLint,
        GLsizei,
        GLsizei,
        GLenum,
        GLenum,
        *const c_void,
    ),
    gl_create_shader: unsafe extern "C" fn(GLenum) -> GLuint,
    gl_shader_source: unsafe extern "C" fn(GLuint, GLsizei, *const *const c_char, *const GLint),
    gl_compile_shader: unsafe extern "C" fn(GLuint),
    gl_get_shaderiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    gl_create_program: unsafe extern "C" fn() -> GLuint,
    gl_attach_shader: unsafe extern "C" fn(GLuint, GLuint),
    gl_link_program: unsafe extern "C" fn(GLuint),
    gl_get_programiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    gl_use_program: unsafe extern "C" fn(GLuint),
    gl_get_attrib_location: unsafe extern "C" fn(GLuint, *const c_char) -> GLint,
    gl_get_uniform_location: unsafe extern "C" fn(GLuint, *const c_char) -> GLint,
    gl_gen_buffers: unsafe extern "C" fn(GLsizei, *mut GLuint),
    gl_bind_buffer: unsafe extern "C" fn(GLenum, GLuint),
    gl_buffer_data: unsafe extern "C" fn(GLenum, isize, *const c_void, GLenum),
    gl_enable_vertex_attrib_array: unsafe extern "C" fn(GLuint),
    gl_vertex_attrib_pointer:
        unsafe extern "C" fn(GLuint, GLint, GLenum, u8, GLsizei, *const c_void),
    gl_uniform1i: unsafe extern "C" fn(GLint, GLint),
    gl_uniform1f: unsafe extern "C" fn(GLint, GLfloat),
    gl_uniform2f: unsafe extern "C" fn(GLint, GLfloat, GLfloat),
    gl_uniform_matrix4fv: Option<unsafe extern "C" fn(GLint, GLsizei, u8, *const GLfloat)>,
    gl_active_texture: unsafe extern "C" fn(GLenum),
    gl_draw_arrays: unsafe extern "C" fn(GLenum, GLint, GLsizei),
    gl_delete_textures: unsafe extern "C" fn(GLsizei, *const GLuint),
    gl_delete_buffers: unsafe extern "C" fn(GLsizei, *const GLuint),
    gl_pixel_storei: unsafe extern "C" fn(GLenum, GLint),
    gl_enable: unsafe extern "C" fn(GLenum),
    gl_disable: unsafe extern "C" fn(GLenum),
    gl_blend_func: unsafe extern "C" fn(GLenum, GLenum),
    gl_delete_program: Option<unsafe extern "C" fn(GLuint)>,
    gl_get_shader_info_log: Option<unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut u8)>,
    gl_get_program_info_log: Option<unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut u8)>,
    // FBO para cadenas de shaders (GLES2 los incluye en el core).
    gl_gen_framebuffers: Option<unsafe extern "C" fn(GLsizei, *mut GLuint)>,
    gl_bind_framebuffer: Option<unsafe extern "C" fn(GLenum, GLuint)>,
    gl_framebuffer_texture_2d: Option<unsafe extern "C" fn(GLenum, GLenum, GLenum, GLuint, GLint)>,
    gl_check_framebuffer_status: Option<unsafe extern "C" fn(GLenum) -> GLenum>,
    gl_delete_framebuffers: Option<unsafe extern "C" fn(GLsizei, *const GLuint)>,
}

unsafe fn sym<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    lib.get::<T>(name)
        .map(|s| *s)
        .map_err(|e| format!("{}: {e}", String::from_utf8_lossy(name)))
}

impl Gpu {
    pub fn open() -> Result<Self, String> {
        eprintln!("start-player: gpu: trying EGL/GLES...");
        unsafe {
            let egl = Library::new("libEGL.so.1")
                .or_else(|_| Library::new("libEGL.so"))
                .map_err(|e| format!("libEGL: {e}"))?;
            let gles = Library::new("libGLESv2.so.2")
                .or_else(|_| Library::new("libGLESv2.so"))
                .map_err(|e| format!("libGLESv2: {e}"))?;
            let egl_get_display: unsafe extern "C" fn(Ptr) -> Ptr = sym(&egl, b"eglGetDisplay\0")?;
            let egl_initialize: unsafe extern "C" fn(Ptr, *mut EGLint, *mut EGLint) -> EGLBoolean =
                sym(&egl, b"eglInitialize\0")?;
            let egl_bind_api: unsafe extern "C" fn(EGLuint) -> EGLBoolean =
                sym(&egl, b"eglBindAPI\0")?;
            let egl_choose_config: unsafe extern "C" fn(
                Ptr,
                *const EGLint,
                *mut Ptr,
                EGLint,
                *mut EGLint,
            ) -> EGLBoolean = sym(&egl, b"eglChooseConfig\0")?;
            let egl_create_window_surface: unsafe extern "C" fn(
                Ptr,
                Ptr,
                Ptr,
                *const EGLint,
            ) -> Ptr = sym(&egl, b"eglCreateWindowSurface\0")?;
            let egl_create_context: unsafe extern "C" fn(Ptr, Ptr, Ptr, *const EGLint) -> Ptr =
                sym(&egl, b"eglCreateContext\0")?;
            let egl_make_current: unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr) -> EGLBoolean =
                sym(&egl, b"eglMakeCurrent\0")?;
            let egl_swap_buffers: unsafe extern "C" fn(Ptr, Ptr) -> EGLBoolean =
                sym(&egl, b"eglSwapBuffers\0")?;
            let egl_swap_interval: unsafe extern "C" fn(Ptr, EGLint) -> EGLBoolean =
                sym(&egl, b"eglSwapInterval\0")?;
            let egl_query_surface: unsafe extern "C" fn(
                Ptr,
                Ptr,
                EGLint,
                *mut EGLint,
            ) -> EGLBoolean = sym(&egl, b"eglQuerySurface\0")?;
            let egl_terminate: unsafe extern "C" fn(Ptr) -> EGLBoolean =
                sym(&egl, b"eglTerminate\0")?;

            let display = egl_get_display(EGL_DEFAULT_DISPLAY);
            if display == EGL_NO_DISPLAY {
                return Err("eglGetDisplay returned EGL_NO_DISPLAY".into());
            }
            if egl_initialize(display, ptr::null_mut(), ptr::null_mut()) == EGL_FALSE {
                return Err("eglInitialize failed".into());
            }
            egl_bind_api(EGL_OPENGL_ES_API);
            let attrs = [
                EGL_SURFACE_TYPE,
                EGL_WINDOW_BIT,
                EGL_RED_SIZE,
                8,
                EGL_GREEN_SIZE,
                8,
                EGL_BLUE_SIZE,
                8,
                EGL_ALPHA_SIZE,
                0,
                EGL_RENDERABLE_TYPE,
                EGL_OPENGL_ES2_BIT,
                EGL_NONE,
            ];
            let mut cfg: Ptr = ptr::null_mut();
            let mut n = 0;
            if egl_choose_config(display, attrs.as_ptr(), &mut cfg, 1, &mut n) == EGL_FALSE
                || n == 0
            {
                return Err("eglChooseConfig failed or no config".into());
            }
            let mut win = Box::new(FbdevWindow {
                width: 720,
                height: 480,
            });
            let native = &mut *win as *mut FbdevWindow as Ptr;
            let mut surface = egl_create_window_surface(display, cfg, native, ptr::null());
            if surface == EGL_NO_SURFACE {
                eprintln!(
                    "start-player: gpu: eglCreateWindowSurface with native failed, retrying null"
                );
                surface = egl_create_window_surface(display, cfg, ptr::null_mut(), ptr::null());
            }
            if surface == EGL_NO_SURFACE {
                return Err("eglCreateWindowSurface failed (native and null)".into());
            }
            let ctx_attrs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
            let context = egl_create_context(display, cfg, EGL_NO_CONTEXT, ctx_attrs.as_ptr());
            if context == EGL_NO_CONTEXT {
                return Err("eglCreateContext failed".into());
            }
            if egl_make_current(display, surface, surface, context) == EGL_FALSE {
                return Err("eglMakeCurrent failed".into());
            }
            egl_swap_interval(display, 1);
            let (mut w, mut h) = (720i32, 480i32);
            egl_query_surface(display, surface, EGL_WIDTH, &mut w);
            egl_query_surface(display, surface, EGL_HEIGHT, &mut h);
            if w <= 0 {
                w = 720;
            }
            if h <= 0 {
                h = 480;
            }
            win.width = w as u16;
            win.height = h as u16;

            macro_rules! gs {
                ($n:literal) => {
                    sym::<_>(&gles, $n)?
                };
            }
            let gl_viewport: unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei) =
                gs!(b"glViewport\0");
            let gl_clear_color: unsafe extern "C" fn(GLfloat, GLfloat, GLfloat, GLfloat) =
                gs!(b"glClearColor\0");
            let gl_clear: unsafe extern "C" fn(GLenum) = gs!(b"glClear\0");
            let gl_gen_textures: unsafe extern "C" fn(GLsizei, *mut GLuint) =
                gs!(b"glGenTextures\0");
            let gl_bind_texture: unsafe extern "C" fn(GLenum, GLuint) = gs!(b"glBindTexture\0");
            let gl_tex_parameteri: unsafe extern "C" fn(GLenum, GLenum, GLint) =
                gs!(b"glTexParameteri\0");
            let gl_tex_image_2d: unsafe extern "C" fn(
                GLenum,
                GLint,
                GLint,
                GLsizei,
                GLsizei,
                GLint,
                GLenum,
                GLenum,
                *const c_void,
            ) = gs!(b"glTexImage2D\0");
            let gl_tex_sub_image_2d: unsafe extern "C" fn(
                GLenum,
                GLint,
                GLint,
                GLint,
                GLsizei,
                GLsizei,
                GLenum,
                GLenum,
                *const c_void,
            ) = gs!(b"glTexSubImage2D\0");
            let gl_create_shader: unsafe extern "C" fn(GLenum) -> GLuint = gs!(b"glCreateShader\0");
            let gl_shader_source: unsafe extern "C" fn(
                GLuint,
                GLsizei,
                *const *const c_char,
                *const GLint,
            ) = gs!(b"glShaderSource\0");
            let gl_compile_shader: unsafe extern "C" fn(GLuint) = gs!(b"glCompileShader\0");
            let gl_get_shaderiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint) =
                gs!(b"glGetShaderiv\0");
            let gl_create_program: unsafe extern "C" fn() -> GLuint = gs!(b"glCreateProgram\0");
            let gl_attach_shader: unsafe extern "C" fn(GLuint, GLuint) = gs!(b"glAttachShader\0");
            let gl_link_program: unsafe extern "C" fn(GLuint) = gs!(b"glLinkProgram\0");
            let gl_get_programiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint) =
                gs!(b"glGetProgramiv\0");
            let gl_use_program: unsafe extern "C" fn(GLuint) = gs!(b"glUseProgram\0");
            let gl_get_attrib_location: unsafe extern "C" fn(GLuint, *const c_char) -> GLint =
                gs!(b"glGetAttribLocation\0");
            let gl_get_uniform_location: unsafe extern "C" fn(GLuint, *const c_char) -> GLint =
                gs!(b"glGetUniformLocation\0");
            let gl_gen_buffers: unsafe extern "C" fn(GLsizei, *mut GLuint) = gs!(b"glGenBuffers\0");
            let gl_bind_buffer: unsafe extern "C" fn(GLenum, GLuint) = gs!(b"glBindBuffer\0");
            let gl_buffer_data: unsafe extern "C" fn(GLenum, isize, *const c_void, GLenum) =
                gs!(b"glBufferData\0");
            let gl_enable_vertex_attrib_array: unsafe extern "C" fn(GLuint) =
                gs!(b"glEnableVertexAttribArray\0");
            let gl_vertex_attrib_pointer: unsafe extern "C" fn(
                GLuint,
                GLint,
                GLenum,
                u8,
                GLsizei,
                *const c_void,
            ) = gs!(b"glVertexAttribPointer\0");
            let gl_uniform1i: unsafe extern "C" fn(GLint, GLint) = gs!(b"glUniform1i\0");
            let gl_uniform1f: unsafe extern "C" fn(GLint, GLfloat) = gs!(b"glUniform1f\0");
            let gl_uniform2f: unsafe extern "C" fn(GLint, GLfloat, GLfloat) = gs!(b"glUniform2f\0");
            let gl_uniform_matrix4fv: Option<
                unsafe extern "C" fn(GLint, GLsizei, u8, *const GLfloat),
            > = sym(&gles, b"glUniformMatrix4fv\0").ok();
            let gl_active_texture: unsafe extern "C" fn(GLenum) = gs!(b"glActiveTexture\0");
            let gl_draw_arrays: unsafe extern "C" fn(GLenum, GLint, GLsizei) =
                gs!(b"glDrawArrays\0");
            let gl_delete_textures: unsafe extern "C" fn(GLsizei, *const GLuint) =
                gs!(b"glDeleteTextures\0");
            let gl_delete_buffers: unsafe extern "C" fn(GLsizei, *const GLuint) =
                gs!(b"glDeleteBuffers\0");
            let gl_pixel_storei: unsafe extern "C" fn(GLenum, GLint) = gs!(b"glPixelStorei\0");
            let gl_enable: unsafe extern "C" fn(GLenum) = gs!(b"glEnable\0");
            let gl_disable: unsafe extern "C" fn(GLenum) = gs!(b"glDisable\0");
            let gl_blend_func: unsafe extern "C" fn(GLenum, GLenum) = gs!(b"glBlendFunc\0");
            let gl_delete_program: Option<unsafe extern "C" fn(GLuint)> =
                sym(&gles, b"glDeleteProgram\0").ok();
            let gl_get_shader_info_log: Option<
                unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut u8),
            > = sym(&gles, b"glGetShaderInfoLog\0").ok();
            let gl_get_program_info_log: Option<
                unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut u8),
            > = sym(&gles, b"glGetProgramInfoLog\0").ok();
            let gl_gen_framebuffers: Option<unsafe extern "C" fn(GLsizei, *mut GLuint)> =
                sym(&gles, b"glGenFramebuffers\0").ok();
            let gl_bind_framebuffer: Option<unsafe extern "C" fn(GLenum, GLuint)> =
                sym(&gles, b"glBindFramebuffer\0").ok();
            let gl_framebuffer_texture_2d: Option<
                unsafe extern "C" fn(GLenum, GLenum, GLenum, GLuint, GLint),
            > = sym(&gles, b"glFramebufferTexture2D\0").ok();
            let gl_check_framebuffer_status: Option<unsafe extern "C" fn(GLenum) -> GLenum> =
                sym(&gles, b"glCheckFramebufferStatus\0").ok();
            let gl_delete_framebuffers: Option<unsafe extern "C" fn(GLsizei, *const GLuint)> =
                sym(&gles, b"glDeleteFramebuffers\0").ok();

            gl_viewport(0, 0, w, h);
            // Sin `glClear` negro + `eglSwapBuffers` al abrir: eso presentaba
            // buffers vacíos negros mientras se compilaban los shaders el
            // resto de `open()`, un pantallazo negro tras el bootlogo. El
            // primer `present_*` posterior dibuja a pantalla completa
            // (limpia y sobrescribe el buffer en el mismo frame), así que
            // no hace falta sanear el swapchain presentando negro antes.
            let mut tex = 0u32;
            gl_gen_textures(1, &mut tex);
            gl_bind_texture(GL_TEXTURE_2D, tex);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            gl_pixel_storei(0x0CF5 /*UNPACK_ALIGNMENT*/, 1);
            let zero_tex = [0u32; 4];
            gl_tex_image_2d(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as GLint,
                2,
                2,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                zero_tex.as_ptr().cast(),
            );
            let mut bezel_tex = 0u32;
            gl_gen_textures(1, &mut bezel_tex);
            gl_bind_texture(GL_TEXTURE_2D, bezel_tex);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            gl_tex_image_2d(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as GLint,
                2,
                2,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                zero_tex.as_ptr().cast(),
            );
            let mut pill_tex = 0u32;
            gl_gen_textures(1, &mut pill_tex);
            gl_bind_texture(GL_TEXTURE_2D, pill_tex);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            gl_tex_image_2d(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as GLint,
                2,
                2,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                zero_tex.as_ptr().cast(),
            );
            let mut osd_tex = 0u32;
            gl_gen_textures(1, &mut osd_tex);
            gl_bind_texture(GL_TEXTURE_2D, osd_tex);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            gl_tex_image_2d(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as GLint,
                2,
                2,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                zero_tex.as_ptr().cast(),
            );

            let vs_src = b"attribute vec2 aPos;attribute vec2 aUv;varying vec2 vUv;void main(){gl_Position=vec4(aPos,0.0,1.0);vUv=aUv;}\0";
            // FS base: grado de color + modos LCD de `Screen Effect`
            // (0 None, 1 Grid, 2 LCD3x, 3 Dot). La celda de subpíxel se
            // ancla a `gl_FragCoord` (con `highp` si existe): derivarla de
            // `vUv` en `mediump` cuantizaba la fase en fp16 y producía
            // bandas de moiré verticales. LCD3x usa las constantes de
            // NextUI (`(6+sin)/7`, `(24+sin)/25`).
            let fs_src = b"#ifdef GL_FRAGMENT_PRECISION_HIGH\nprecision highp float;\n#else\nprecision mediump float;\n#endif\n\
varying vec2 vUv;\n\
uniform sampler2D uTex;\n\
uniform float uEffect;\n\
uniform float uTemp;\n\
uniform float uSaturation;\n\
uniform float uContrast;\n\
uniform float uBright;\n\
uniform float uOsdAlpha;\n\
uniform vec2 uSrcSize;\n\
uniform vec2 uDstSize;\n\
uniform vec2 uDstOrigin;\n\
vec2 gridBand(vec2 x){ return floor(x)/3.0 + min(fract(x), vec2(1.0/3.0)); }\n\
float dotW(vec2 f, vec2 o, float bloom){ return exp(-4.0*length(f-(o+vec2(0.5)))*bloom); }\n\
void main(){\n\
vec4 c=texture2D(uTex,vUv);\n\
vec3 rgb=c.bgr;\n\
int mode=int(uEffect+0.5);\n\
vec2 dstSize=max(uDstSize, vec2(1.0));\n\
vec2 cell=(gl_FragCoord.xy-uDstOrigin)*(uSrcSize/dstSize);\n\
vec2 f=fract(cell);\n\
vec2 hp=0.5*uSrcSize/dstSize;\n\
if(mode==1){\n\
vec2 edge=(gridBand(f+hp)-gridBand(f-hp))/(2.0*hp);\n\
rgb*=1.0-0.75*max(edge.x,edge.y);\n\
}else if(mode==2){\n\
float yfac=(6.0+sin(f.y*6.283185307))/7.0;\n\
vec3 xfac=(24.0+sin(f.x*6.283185307+vec3(0.0,0.0,-3.14159274)))/25.0;\n\
rgb*=yfac*xfac;\n\
}else if(mode==3){\n\
float lum0=dot(rgb,vec3(0.30,0.59,0.11));\n\
float bloom=mix(1.05,0.95,lum0);\n\
float mid=dotW(f,vec2(0.0),bloom);\n\
float sum=0.0;\n\
for(int j=-1;j<=1;j++){ for(int i=-1;i<=1;i++){ sum+=dotW(f,vec2(float(i),float(j)),bloom); } }\n\
rgb=mix(rgb,mix(1.2*rgb*mid,rgb*sum,0.85),0.85);\n\
}\n\
float warm=max(-uTemp,0.0);float cool=max(uTemp,0.0);vec3 tint=vec3(1.0+0.18*warm-0.12*cool,1.0-0.05*abs(uTemp),1.0-0.18*warm+0.15*cool);rgb=rgb*max(tint,vec3(0.0));float luma=dot(rgb,vec3(0.2126,0.7152,0.0722));rgb=mix(vec3(luma),rgb,1.0+uSaturation);rgb=(rgb-0.5)*(1.0+uContrast)+0.5;gl_FragColor=vec4(clamp(rgb*uBright,0.0,1.0),mix(1.0,c.a,clamp(uOsdAlpha,0.0,1.0)));}\0";
            let prog = make_prog(
                gl_create_shader,
                gl_shader_source,
                gl_compile_shader,
                gl_get_shaderiv,
                gl_get_shader_info_log,
                gl_create_program,
                gl_attach_shader,
                gl_link_program,
                gl_get_programiv,
                gl_get_program_info_log,
                "base",
                vs_src,
                fs_src,
            )?;
            gl_use_program(prog);
            let a_pos_name = b"aPos\0";
            let a_uv_name = b"aUv\0";
            let u_tex_name = b"uTex\0";
            let u_bright_name = b"uBright\0";
            let u_phosphor_name = b"uPhosphor\0";
            let u_temp_name = b"uTemp\0";
            let u_saturation_name = b"uSaturation\0";
            let u_contrast_name = b"uContrast\0";
            let u_effect_name = b"uEffect\0";
            let u_osd_alpha_name = b"uOsdAlpha\0";
            let u_src_size_name = b"uSrcSize\0";
            let u_dst_size_name = b"uDstSize\0";
            let u_dst_origin_name = b"uDstOrigin\0";
            let a_pos = gl_get_attrib_location(prog, a_pos_name.as_ptr().cast());
            let a_uv = gl_get_attrib_location(prog, a_uv_name.as_ptr().cast());
            let u_tex = gl_get_uniform_location(prog, u_tex_name.as_ptr().cast());
            let u_bright = gl_get_uniform_location(prog, u_bright_name.as_ptr().cast());
            let u_phosphor = gl_get_uniform_location(prog, u_phosphor_name.as_ptr().cast());
            let u_temp = gl_get_uniform_location(prog, u_temp_name.as_ptr().cast());
            let u_saturation = gl_get_uniform_location(prog, u_saturation_name.as_ptr().cast());
            let u_contrast = gl_get_uniform_location(prog, u_contrast_name.as_ptr().cast());
            let u_effect = gl_get_uniform_location(prog, u_effect_name.as_ptr().cast());
            let u_osd_alpha = gl_get_uniform_location(prog, u_osd_alpha_name.as_ptr().cast());
            let u_src_size = gl_get_uniform_location(prog, u_src_size_name.as_ptr().cast());
            let u_dst_size = gl_get_uniform_location(prog, u_dst_size_name.as_ptr().cast());
            let u_dst_origin = gl_get_uniform_location(prog, u_dst_origin_name.as_ptr().cast());
            let mut vbo = 0u32;
            gl_gen_buffers(1, &mut vbo);
            gl_bind_buffer(GL_ARRAY_BUFFER, vbo);
            // x,y,u,v for triangle strip covering full screen, updated per frame
            let verts: [f32; 16] = [
                -1., -1., 0., 1., 1., -1., 1., 1., -1., 1., 0., 0., 1., 1., 1., 0.,
            ];
            gl_buffer_data(
                GL_ARRAY_BUFFER,
                (verts.len() * 4) as isize,
                verts.as_ptr().cast(),
                GL_STATIC_DRAW,
            );
            gl_enable_vertex_attrib_array(a_pos as GLuint);
            gl_vertex_attrib_pointer(a_pos as GLuint, 2, GL_FLOAT, GL_FALSE, 16, ptr::null());
            gl_enable_vertex_attrib_array(a_uv as GLuint);
            gl_vertex_attrib_pointer(
                a_uv as GLuint,
                2,
                GL_FLOAT,
                GL_FALSE,
                16,
                UV_ATTRIB_OFFSET as *const c_void,
            );
            gl_uniform1i(u_tex, 0);
            gl_uniform2f(u_src_size, 1.0, 1.0);
            gl_uniform2f(u_dst_size, 1.0, 1.0);
            gl_uniform2f(u_dst_origin, 0.0, 0.0);
            gl_uniform1f(u_bright, 1.0);
            gl_uniform1f(u_phosphor, 0.0);
            gl_uniform1f(u_temp, 0.0);
            gl_uniform1f(u_saturation, 0.0);
            gl_uniform1f(u_contrast, 0.0);
            gl_uniform1f(u_effect, 0.0);
            gl_uniform1f(u_osd_alpha, 0.0);
            gl_active_texture(GL_TEXTURE0);
            gl_bind_texture(GL_TEXTURE_2D, tex);
            gl_pixel_storei(0x0CF5 /*UNPACK_ALIGNMENT*/, 1);

            gl_use_program(prog);
            gl_active_texture(GL_TEXTURE0);
            gl_bind_texture(GL_TEXTURE_2D, tex);

            eprintln!("start-player: GPU EGL OK {}x{}", w, h);
            Ok(Gpu {
                _egl: egl,
                _gles: gles,
                display,
                surface,
                context,
                win,
                w: w as u32,
                h: h as u32,
                tex,
                tex_w: 0,
                tex_h: 0,
                osd_tex,
                osd_tex_w: 0,
                osd_tex_h: 0,
                osd_tex_hash: 0,
                osd_tex_x: 0,
                osd_tex_y: 0,
                bezel_tex,
                bezel_tex_w: 0,
                bezel_tex_h: 0,
                pill_tex,
                pill_tex_w: 0,
                pill_tex_h: 0,
                pill_id: 0,
                pill_active: false,
                pill_x: 0,
                pill_y: 0,
                bezel_id: 0,
                bezel_active: false,
                prog,
                a_pos,
                a_uv,
                u_tex,
                u_effect,
                u_src_size,
                u_dst_size,
                u_dst_origin,
                u_temp,
                u_saturation,
                u_contrast,
                u_bright,
                u_osd_alpha,
                // no-op: clean shader, no color vars
                temp: 0.0,
                saturation: 0.0,
                contrast: 0.0,
                front_scaling: 1,
                front_effect: 0,
                swap_interval: 1,
                vbo,
                last_quad_vertices: None,
                shader: None,
                egl_get_display,
                egl_initialize,
                egl_bind_api,
                egl_choose_config,
                egl_create_window_surface,
                egl_create_context,
                egl_make_current,
                egl_swap_buffers,
                egl_swap_interval,
                egl_query_surface,
                egl_terminate,
                gl_viewport,
                gl_clear_color,
                gl_clear,
                gl_gen_textures,
                gl_bind_texture,
                gl_tex_parameteri,
                gl_tex_image_2d,
                gl_tex_sub_image_2d,
                gl_create_shader,
                gl_shader_source,
                gl_compile_shader,
                gl_get_shaderiv,
                gl_create_program,
                gl_attach_shader,
                gl_link_program,
                gl_get_programiv,
                gl_use_program,
                gl_get_attrib_location,
                gl_get_uniform_location,
                gl_gen_buffers,
                gl_bind_buffer,
                gl_buffer_data,
                gl_enable_vertex_attrib_array,
                gl_vertex_attrib_pointer,
                gl_uniform1i,
                gl_uniform1f,
                gl_uniform2f,
                gl_uniform_matrix4fv,
                gl_active_texture,
                gl_draw_arrays,
                gl_delete_textures,
                gl_delete_buffers,
                gl_pixel_storei,
                gl_enable,
                gl_disable,
                gl_blend_func,
                gl_delete_program,
                gl_get_shader_info_log,
                gl_get_program_info_log,
                gl_gen_framebuffers,
                gl_bind_framebuffer,
                gl_framebuffer_texture_2d,
                gl_check_framebuffer_status,
                gl_delete_framebuffers,
            })
        }
    }

    /// 0..=100 soft colour grade; 50 is neutral. Mirrors the UI framebuffer tint.
    pub fn set_color_temperature(&mut self, percent: u8) {
        self.temp = (percent.min(100) as f32 - 50.0) / 50.0;
    }

    /// Saturation/contrast steps (0..=9, 0 = Off), stored as shader boosts
    /// with the same tops as the launcher UI: saturation `step/9*0.6`,
    /// contrast `step/9*0.2`.
    pub fn set_saturation_contrast(&mut self, saturation: u8, contrast: u8) {
        self.saturation = (saturation.min(9) as f32 / 9.0) * 0.6;
        self.contrast = (contrast.min(9) as f32 / 9.0) * 0.2;
    }

    /// Opciones seguras de `Frontend` (Fase B). `smooth == false` y
    /// `scaling == 1` (Aspect) reproducen exactamente el camino histórico.
    /// Sólo cambia el estado del filtro y del rectángulo; el
    /// `eglSwapBuffers` de `present_scaled_bright_phosphor` sigue intacto
    /// (sincroniza el frame, sin forzar vaciado por frame).
    pub fn set_frontend_options(&mut self, smooth: bool, scaling: u8, effect: u8) {
        let filter = if smooth {
            0x2601 /* GL_LINEAR */
        } else {
            GL_NEAREST
        };
        unsafe {
            (self.gl_bind_texture)(GL_TEXTURE_2D, self.tex);
            (self.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, filter);
            (self.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, filter);
        }
        self.front_scaling = scaling;
        self.front_effect = clamp_screen_effect(effect);
        unsafe {
            (self.gl_uniform1f)(self.u_effect, self.front_effect as f32);
        }
    }

    /// Sube los uniforms de `Screen Effect` para un rect destino dado:
    /// tamaño de la textura fuente, tamaño en píxeles del rect y su
    /// origen en coordenadas GL (y desde abajo). Debe llamarse con el
    /// programa base activo.
    #[allow(clippy::too_many_arguments)]
    fn set_effect_uniforms(
        &mut self,
        sw: u32,
        sh: u32,
        dst_x: f32,
        dst_y: f32,
        dst_w: f32,
        dst_h: f32,
        effect: u8,
    ) {
        unsafe {
            (self.gl_uniform1f)(self.u_effect, f32::from(clamp_screen_effect(effect)));
            (self.gl_uniform2f)(self.u_src_size, (sw.max(1)) as f32, (sh.max(1)) as f32);
            (self.gl_uniform2f)(self.u_dst_size, dst_w.max(1.0), dst_h.max(1.0));
            (self.gl_uniform2f)(self.u_dst_origin, dst_x, self.h as f32 - (dst_y + dst_h));
        }
    }

    /// Cambia el intervalo de swap EGL (0 = sin bloqueo en vsync,
    /// 1 = vsync-locked) sin repetir la llamada si ya está activo.
    pub fn set_swap_interval(&mut self, interval: i32) {
        if interval == self.swap_interval {
            return;
        }
        unsafe {
            (self.egl_swap_interval)(self.display, interval);
        }
        self.swap_interval = interval;
    }

    /// Instala o retira la cadena de shaders. Con `None` se libera todo y el
    /// `present_scaled_bright_phosphor` histórico queda exactamente igual.
    pub fn set_shader(&mut self, preset: Option<&ShaderPreset>) -> Result<(), String> {
        self.clear_shader();
        let Some(preset) = preset else {
            return Ok(());
        };
        if preset.passes.is_empty() || preset.passes.len() > MAX_SHADER_PASSES {
            return Ok(());
        }

        let gen_fb = self
            .gl_gen_framebuffers
            .ok_or("glGenFramebuffers unavailable")?;
        let bind_fb = self
            .gl_bind_framebuffer
            .ok_or("glBindFramebuffer unavailable")?;
        let attach_fb = self
            .gl_framebuffer_texture_2d
            .ok_or("glFramebufferTexture2D unavailable")?;
        let _check_fb = self
            .gl_check_framebuffer_status
            .ok_or("glCheckFramebufferStatus unavailable")?;
        let mut runtime = ShaderChain {
            passes: Vec::new(),
            fbos: Vec::new(),
            textures: Vec::new(),
            sizes: Vec::new(),
            final_program: 0,
            final_a_pos: -1,
            final_a_uv: -1,
            final_tex: -1,
            frame_count: 0,
        };
        let result = unsafe {
            (|| -> Result<(), String> {
                // Pase final interno (flip Y): se compila antes que los pases
                // de usuario para que un fallo aquí no deje objetos a medias.
                runtime.final_program = make_prog(
                    self.gl_create_shader,
                    self.gl_shader_source,
                    self.gl_compile_shader,
                    self.gl_get_shaderiv,
                    self.gl_get_shader_info_log,
                    self.gl_create_program,
                    self.gl_attach_shader,
                    self.gl_link_program,
                    self.gl_get_programiv,
                    self.gl_get_program_info_log,
                    "final pass",
                    FINAL_PASS_VS,
                    FINAL_PASS_FS,
                )?;
                runtime.final_a_pos = attrib(
                    self.gl_get_attrib_location,
                    runtime.final_program,
                    &["aPosition"],
                );
                runtime.final_a_uv = attrib(
                    self.gl_get_attrib_location,
                    runtime.final_program,
                    &["aTexCoord"],
                );
                runtime.final_tex =
                    uniform(self.gl_get_uniform_location, runtime.final_program, "uTex");
                for (index, pass) in preset.passes.iter().enumerate() {
                    let source = fs::read_to_string(&pass.path)
                        .map_err(|error| format!("{}: {error}", pass.path))?;
                    let (vertex, fragment, samplers) = build_sources(&source, &pass.params);
                    let vs =
                        CString::new(vertex).map_err(|error| format!("shader source: {error}"))?;
                    let fs = CString::new(fragment)
                        .map_err(|error| format!("shader source: {error}"))?;
                    let program = make_prog(
                        self.gl_create_shader,
                        self.gl_shader_source,
                        self.gl_compile_shader,
                        self.gl_get_shaderiv,
                        self.gl_get_shader_info_log,
                        self.gl_create_program,
                        self.gl_attach_shader,
                        self.gl_link_program,
                        self.gl_get_programiv,
                        self.gl_get_program_info_log,
                        &pass.path,
                        vs.as_bytes(),
                        fs.as_bytes(),
                    )?;
                    let sampler_locs: Vec<GLint> = samplers
                        .iter()
                        .map(|name| uniform(self.gl_get_uniform_location, program, name))
                        .filter(|location| *location >= 0)
                        .collect();
                    let mut params = Vec::new();
                    for param in &pass.params {
                        params.push((
                            param.name.clone(),
                            uniform(self.gl_get_uniform_location, program, &param.name),
                            param.value,
                        ));
                    }
                    let a_pos = attrib(
                        self.gl_get_attrib_location,
                        program,
                        &["aPosition", "aPos", "VertexCoord"],
                    );
                    let a_uv = attrib(
                        self.gl_get_attrib_location,
                        program,
                        &["aTexCoord", "aUv", "TexCoord"],
                    );
                    for location in &sampler_locs {
                        (self.gl_use_program)(program);
                        (self.gl_uniform1i)(*location, 0);
                    }
                    let mvp_matrix = uniform(self.gl_get_uniform_location, program, "MVPMatrix");
                    if mvp_matrix >= 0 {
                        if let Some(set_matrix) = self.gl_uniform_matrix4fv {
                            let identity: [GLfloat; 16] = [
                                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0,
                                0.0, 0.0, 1.0,
                            ];
                            set_matrix(mvp_matrix, 1, GL_FALSE, identity.as_ptr());
                        }
                    }
                    runtime.passes.push(ShaderProgram {
                        program,
                        output_size: uniform(self.gl_get_uniform_location, program, "OutputSize"),
                        texture_size: uniform(self.gl_get_uniform_location, program, "TextureSize"),
                        input_size: uniform(self.gl_get_uniform_location, program, "InputSize"),
                        orig_texture_size: uniform(
                            self.gl_get_uniform_location,
                            program,
                            "OrigTextureSize",
                        ),
                        orig_input_size: uniform(
                            self.gl_get_uniform_location,
                            program,
                            "OrigInputSize",
                        ),
                        frame_direction: uniform(
                            self.gl_get_uniform_location,
                            program,
                            "FrameDirection",
                        ),
                        frame_count: uniform(self.gl_get_uniform_location, program, "FrameCount"),
                        frame_count_int: is_int_uniform(&source, "FrameCount"),
                        bright: uniform(self.gl_get_uniform_location, program, "uBright"),
                        temp: uniform(self.gl_get_uniform_location, program, "uTemp"),
                        saturation: uniform(self.gl_get_uniform_location, program, "uSaturation"),
                        contrast: uniform(self.gl_get_uniform_location, program, "uContrast"),
                        params,
                        a_pos,
                        a_uv,
                        scale: pass.scale.max(1),
                        scale_type: pass.scale_type,
                    });
                    // Todo pase de usuario tiene FBO propio, incluido el
                    // último: la presentación la hace el pase final interno.
                    {
                        let mut texture = 0;
                        (self.gl_gen_textures)(1, &mut texture);
                        (self.gl_bind_texture)(GL_TEXTURE_2D, texture);
                        let sampled_by = preset.passes.get(index + 1).unwrap_or(pass);
                        let filter = match sampled_by.filter {
                            crate::options::ShaderFilter::Nearest => GL_NEAREST,
                            crate::options::ShaderFilter::Linear => GL_LINEAR,
                        };
                        (self.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, filter);
                        (self.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, filter);
                        (self.gl_tex_parameteri)(
                            GL_TEXTURE_2D,
                            GL_TEXTURE_WRAP_S,
                            GL_CLAMP_TO_EDGE,
                        );
                        (self.gl_tex_parameteri)(
                            GL_TEXTURE_2D,
                            GL_TEXTURE_WRAP_T,
                            GL_CLAMP_TO_EDGE,
                        );
                        (self.gl_tex_image_2d)(
                            GL_TEXTURE_2D,
                            0,
                            GL_RGBA as GLint,
                            2,
                            2,
                            0,
                            GL_RGBA,
                            GL_UNSIGNED_BYTE,
                            ptr::null(),
                        );
                        let mut fbo = 0;
                        gen_fb(1, &mut fbo);
                        bind_fb(GL_FRAMEBUFFER, fbo);
                        attach_fb(
                            GL_FRAMEBUFFER,
                            GL_COLOR_ATTACHMENT0,
                            GL_TEXTURE_2D,
                            texture,
                            0,
                        );
                        bind_fb(GL_FRAMEBUFFER, 0);
                        runtime.textures.push(texture);
                        runtime.fbos.push(fbo);
                        runtime.sizes.push((0, 0));
                    }
                }
                (self.gl_use_program)(self.prog);
                Ok(())
            })()
        };
        if result.is_err() {
            self.free_runtime(&runtime);
        } else {
            self.shader = Some(runtime);
        }
        result
    }

    /// Retira la cadena y vuelve al único pase histórico.
    pub fn clear_shader(&mut self) {
        if let Some(runtime) = self.shader.take() {
            self.free_runtime(&runtime);
        }
        if let Some(bind_fb) = self.gl_bind_framebuffer {
            unsafe { bind_fb(GL_FRAMEBUFFER, 0) };
        }
    }

    /// Actualiza los uniformes de los `#pragma parameter` sin recompilar.
    pub fn update_shader_params(&mut self, preset: &ShaderPreset) {
        let Some(runtime) = self.shader.as_mut() else {
            return;
        };
        unsafe {
            for (index, pass) in preset.passes.iter().enumerate().take(runtime.passes.len()) {
                let program = &mut runtime.passes[index];
                (self.gl_use_program)(program.program);
                for param in &pass.params {
                    if let Some((_, location, value)) = program
                        .params
                        .iter_mut()
                        .find(|(name, _, _)| name == &param.name)
                    {
                        *value = param.value;
                        if *location >= 0 {
                            (self.gl_uniform1f)(*location, param.value);
                        }
                    }
                }
            }
            (self.gl_use_program)(self.prog);
        }
    }

    fn free_runtime(&self, runtime: &ShaderChain) {
        unsafe {
            if let Some(delete_program) = self.gl_delete_program {
                for pass in &runtime.passes {
                    delete_program(pass.program);
                }
                if runtime.final_program != 0 {
                    delete_program(runtime.final_program);
                }
            }
            if let Some(delete_fb) = self.gl_delete_framebuffers {
                if !runtime.fbos.is_empty() {
                    delete_fb(runtime.fbos.len() as GLsizei, runtime.fbos.as_ptr());
                }
            }
            if !runtime.textures.is_empty() {
                (self.gl_delete_textures)(
                    runtime.textures.len() as GLsizei,
                    runtime.textures.as_ptr(),
                );
            }
        }
        let _ = GL_FRAMEBUFFER_COMPLETE;
        let _ = MAX_SHADER_TEXTURE;
    }

    /// Ruta GPU única del juego, con o sin OSD: misma geometría
    /// (`frontend_rect` ya aplicado por el llamador en `dst_*`), mismos
    /// uniformes y mismo muestreo; el overlay solo añade `draw_osd_quad`
    /// antes del swap. Sustituye a las dos copias históricas
    /// (`present_with_shader` y `present_with_active_shader_and_osd`),
    /// cuyo divergente escalado por CPU al aparecer el OSD desplazaba
    /// los píxeles del juego mientras estaba visible.
    #[allow(clippy::too_many_arguments)]
    fn present_gpu_frame(
        &mut self,
        src: &[u32],
        sw: u32,
        sh: u32,
        dst_x: f32,
        dst_y: f32,
        dst_w: f32,
        dst_h: f32,
        brightness: f32,
        overlay: Option<&OsdOverlay<'_>>,
    ) {
        if sw == 0 || sh == 0 || src.len() < sw as usize * sh as usize {
            return;
        }
        unsafe {
            (self.gl_viewport)(0, 0, self.w as GLint, self.h as GLint);
            (self.gl_clear_color)(0.0, 0.0, 0.0, 1.0);
            (self.gl_clear)(GL_COLOR_BUFFER_BIT);
            (self.gl_bind_texture)(GL_TEXTURE_2D, self.tex);
            if self.tex_w != sw || self.tex_h != sh {
                (self.gl_tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as GLint,
                    sw as GLsizei,
                    sh as GLsizei,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    src.as_ptr().cast(),
                );
                self.tex_w = sw;
                self.tex_h = sh;
            } else {
                (self.gl_tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    sw as GLsizei,
                    sh as GLsizei,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    src.as_ptr().cast(),
                );
            }
            let verts = game_quad_verts(dst_x, dst_y, dst_w, dst_h, self.w, self.h);
            if let Some(chain) = self.shader.as_mut() {
                // Cadena de shaders: renderiza a los FBOs y al framebuffer por defecto.
                let mut input = self.tex;
                let mut input_w = sw;
                let mut input_h = sh;
                let out_w = dst_w.max(1.0) as u32;
                let out_h = dst_h.max(1.0) as u32;
                let bind_fb = self
                    .gl_bind_framebuffer
                    .expect("FBO available when shader is set");
                let attach_fb = self
                    .gl_framebuffer_texture_2d
                    .expect("FBO available when shader is set");
                let check_fb = self
                    .gl_check_framebuffer_status
                    .expect("FBO available when shader is set");
                let last_index = chain.passes.len() - 1;
                for index in 0..=last_index {
                    let last = index == last_index;
                    // El último pase de usuario también renderiza a su FBO
                    // (al tamaño del rect destino, como antes directo a
                    // pantalla); `scale_type == 2` (viewport) fuerza ese
                    // tamaño en cualquier pase. El final interno presenta.
                    let (target_w, target_h) = if last || chain.passes[index].scale_type == 2 {
                        (out_w, out_h)
                    } else {
                        let scale = chain.passes[index].scale.max(1);
                        (
                            (input_w.saturating_mul(scale)).clamp(1, MAX_SHADER_TEXTURE),
                            (input_h.saturating_mul(scale)).clamp(1, MAX_SHADER_TEXTURE),
                        )
                    };
                    {
                        let texture = chain.textures[index];
                        if chain.sizes[index] != (target_w, target_h) {
                            (self.gl_bind_texture)(GL_TEXTURE_2D, texture);
                            (self.gl_tex_image_2d)(
                                GL_TEXTURE_2D,
                                0,
                                GL_RGBA as GLint,
                                target_w as GLsizei,
                                target_h as GLsizei,
                                0,
                                GL_RGBA,
                                GL_UNSIGNED_BYTE,
                                ptr::null(),
                            );
                            chain.sizes[index] = (target_w, target_h);
                        }
                        bind_fb(GL_FRAMEBUFFER, chain.fbos[index]);
                        attach_fb(
                            GL_FRAMEBUFFER,
                            GL_COLOR_ATTACHMENT0,
                            GL_TEXTURE_2D,
                            texture,
                            0,
                        );
                        if check_fb(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                            bind_fb(GL_FRAMEBUFFER, 0);
                            (self.gl_use_program)(self.prog);
                            self.draw_bezel_quad();
                            self.draw_pill_quad();
                            if let Some(ov) = overlay {
                                self.draw_osd_quad(ov);
                            }
                            (self.gl_viewport)(0, 0, self.w as GLint, self.h as GLint);
                            (self.egl_swap_buffers)(self.display, self.surface);
                            return;
                        }
                        (self.gl_viewport)(0, 0, target_w as GLint, target_h as GLint);
                    }
                    let program = &chain.passes[index];
                    (self.gl_use_program)(program.program);
                    set_uniform2f(
                        self.gl_uniform2f,
                        program.output_size,
                        target_w as f32,
                        target_h as f32,
                    );
                    set_uniform2f(
                        self.gl_uniform2f,
                        program.texture_size,
                        input_w as f32,
                        input_h as f32,
                    );
                    set_uniform2f(self.gl_uniform2f, program.input_size, sw as f32, sh as f32);
                    set_uniform2f(
                        self.gl_uniform2f,
                        program.orig_texture_size,
                        sw as f32,
                        sh as f32,
                    );
                    set_uniform2f(
                        self.gl_uniform2f,
                        program.orig_input_size,
                        sw as f32,
                        sh as f32,
                    );
                    if program.frame_direction >= 0 {
                        (self.gl_uniform1i)(program.frame_direction, 1);
                    }
                    if program.frame_count >= 0 {
                        if program.frame_count_int {
                            (self.gl_uniform1i)(program.frame_count, chain.frame_count as GLint);
                        } else {
                            (self.gl_uniform1f)(program.frame_count, chain.frame_count as f32);
                        }
                    }
                    if program.bright >= 0 {
                        (self.gl_uniform1f)(program.bright, brightness);
                    }
                    if program.temp >= 0 {
                        (self.gl_uniform1f)(program.temp, self.temp);
                    }
                    if program.saturation >= 0 {
                        (self.gl_uniform1f)(program.saturation, self.saturation);
                    }
                    if program.contrast >= 0 {
                        (self.gl_uniform1f)(program.contrast, self.contrast);
                    }
                    for (_, location, value) in &program.params {
                        if *location >= 0 {
                            (self.gl_uniform1f)(*location, *value);
                        }
                    }
                    (self.gl_active_texture)(GL_TEXTURE0);
                    (self.gl_bind_texture)(GL_TEXTURE_2D, input);
                    let pass_verts = shader_pass_verts();
                    ensure_quad_vbo(
                        &mut self.last_quad_vertices,
                        self.vbo,
                        self.gl_bind_buffer,
                        self.gl_buffer_data,
                        &pass_verts,
                    );
                    if program.a_pos >= 0 {
                        (self.gl_enable_vertex_attrib_array)(program.a_pos as GLuint);
                        (self.gl_vertex_attrib_pointer)(
                            program.a_pos as GLuint,
                            2,
                            GL_FLOAT,
                            GL_FALSE,
                            16,
                            ptr::null(),
                        );
                    }
                    if program.a_uv >= 0 {
                        (self.gl_enable_vertex_attrib_array)(program.a_uv as GLuint);
                        (self.gl_vertex_attrib_pointer)(
                            program.a_uv as GLuint,
                            2,
                            GL_FLOAT,
                            GL_FALSE,
                            16,
                            UV_ATTRIB_OFFSET as *const c_void,
                        );
                    }
                    (self.gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
                    input = chain.textures[index];
                    input_w = target_w;
                    input_h = target_h;
                }
                // Pase final interno: única inversión Y del pipeline. Lee el
                // último FBO y lo presenta en el rect destino con viewport
                // completo (geometría de `game_quad_verts`, sin el antiguo
                // `glViewport(dst_x, dst_y, ...)` en origen GL invertido).
                bind_fb(GL_FRAMEBUFFER, 0);
                (self.gl_viewport)(0, 0, self.w as GLint, self.h as GLint);
                (self.gl_use_program)(chain.final_program);
                if chain.final_tex >= 0 {
                    (self.gl_uniform1i)(chain.final_tex, 0);
                }
                (self.gl_active_texture)(GL_TEXTURE0);
                (self.gl_bind_texture)(GL_TEXTURE_2D, input);
                let final_verts = final_quad_verts(dst_x, dst_y, dst_w, dst_h, self.w, self.h);
                ensure_quad_vbo(
                    &mut self.last_quad_vertices,
                    self.vbo,
                    self.gl_bind_buffer,
                    self.gl_buffer_data,
                    &final_verts,
                );
                if chain.final_a_pos >= 0 {
                    (self.gl_enable_vertex_attrib_array)(chain.final_a_pos as GLuint);
                    (self.gl_vertex_attrib_pointer)(
                        chain.final_a_pos as GLuint,
                        2,
                        GL_FLOAT,
                        GL_FALSE,
                        16,
                        ptr::null(),
                    );
                }
                if chain.final_a_uv >= 0 {
                    (self.gl_enable_vertex_attrib_array)(chain.final_a_uv as GLuint);
                    (self.gl_vertex_attrib_pointer)(
                        chain.final_a_uv as GLuint,
                        2,
                        GL_FLOAT,
                        GL_FALSE,
                        16,
                        UV_ATTRIB_OFFSET as *const c_void,
                    );
                }
                (self.gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
                (self.gl_use_program)(self.prog);
                (self.gl_uniform1f)(self.u_temp, self.temp);
                (self.gl_uniform1f)(self.u_saturation, self.saturation);
                (self.gl_uniform1f)(self.u_contrast, self.contrast);
                // Con cadena activa el juego no pasa por el FS base: el
                // efecto queda en 0 para el OSD dibujado tras la cadena.
                (self.gl_uniform1f)(self.u_effect, 0.0);
                chain.frame_count = chain.frame_count.wrapping_add(1);
            } else {
                // Camino simple sin shaders: un solo pase al rectángulo destino.
                (self.gl_uniform1f)(self.u_bright, brightness);
                (self.gl_uniform1f)(self.u_temp, self.temp);
                (self.gl_uniform1f)(self.u_saturation, self.saturation);
                (self.gl_uniform1f)(self.u_contrast, self.contrast);
                self.set_effect_uniforms(sw, sh, dst_x, dst_y, dst_w, dst_h, self.front_effect);
                ensure_quad_vbo(
                    &mut self.last_quad_vertices,
                    self.vbo,
                    self.gl_bind_buffer,
                    self.gl_buffer_data,
                    &verts,
                );
                (self.gl_enable_vertex_attrib_array)(self.a_pos as GLuint);
                (self.gl_vertex_attrib_pointer)(
                    self.a_pos as GLuint,
                    2,
                    GL_FLOAT,
                    GL_FALSE,
                    16,
                    ptr::null(),
                );
                (self.gl_enable_vertex_attrib_array)(self.a_uv as GLuint);
                (self.gl_vertex_attrib_pointer)(
                    self.a_uv as GLuint,
                    2,
                    GL_FLOAT,
                    GL_FALSE,
                    16,
                    UV_ATTRIB_OFFSET as *const c_void,
                );
                (self.gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            }
            self.draw_bezel_quad();
            self.draw_pill_quad();
            if let Some(ov) = overlay {
                self.draw_osd_quad(ov);
            }
            // Viewport completo siempre antes del swap: el último pase lo
            // deja en el rect del juego y el siguiente present (UI, otra
            // sesión) heredaría ese recorte.
            (self.gl_viewport)(0, 0, self.w as GLint, self.h as GLint);
            (self.egl_swap_buffers)(self.display, self.surface);
        }
    }

    pub fn present(&mut self, src: &[u32], sw: u32, sh: u32, aspect: f32) {
        let (x0, y0, rw, rh) = frontend_rect(self.front_scaling, aspect, sw, sh, self.w, self.h);
        self.present_scaled(src, sw, sh, x0, y0, rw, rh);
    }

    /// Igual que `present`, pero usa la cadena de shaders activa. Sin cadena
    /// ejecuta exactamente el camino histórico de una sola pasada.
    pub fn present_with_active_shader(
        &mut self,
        src: &[u32],
        sw: u32,
        sh: u32,
        aspect: f32,
        brightness: f32,
    ) {
        // `scale=1.0` reproduce exactamente el comportamiento actual.
        self.present_with_active_shader_zoom(src, sw, sh, aspect, 1.0, brightness);
    }

    /// Igual que `present_with_active_shader` pero escala `(rw, rh)` por `scale`
    /// centrado en `(x0 + rw*0.5, y0 + rh*0.5)`; `scale=1.0` = sin zoom.
    /// `(x0,y0,rw,rh) = frontend_rect(self.front_scaling, aspect, sw, sh, self.w, self.h)`.
    pub fn present_with_active_shader_zoom(
        &mut self,
        src: &[u32],
        sw: u32,
        sh: u32,
        aspect: f32,
        scale: f32,
        brightness: f32,
    ) {
        let (x0, y0, rw, rh) = frontend_rect(self.front_scaling, aspect, sw, sh, self.w, self.h);
        let (zx, zy, zw, zh) = zoomed_dst_rect((x0, y0, rw, rh), scale);
        self.present_gpu_frame(
            src,
            sw,
            sh,
            zx,
            zy,
            zw,
            zh,
            brightness.clamp(0.0, 1.5),
            None,
        );
    }

    /// Devuelve `true` cuando hay una cadena de shaders instalada.
    pub fn has_shader(&self) -> bool {
        self.shader.is_some()
    }

    /// Dibuja el overlay del OSD recortado a su rectángulo sobre el framebuffer
    /// actual, con mezcla alpha. `rgba` ya viene en B,G,R,A porque el programa
    /// base (`self.prog`) invierte R/B al muestrear.
    /// Hash FNV-1a del contenido RGBA de un overlay: identidad barata para
    /// decidir si la textura OSD residente ya contiene este píxel a píxel sin
    /// re-subirlo en cada frame visible.
    fn osd_overlay_hash(rgba: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf29ce484222325;
        for &byte in rgba {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        if hash == 0 {
            1
        } else {
            hash
        }
    }

    pub fn draw_osd_quad(&mut self, overlay: &OsdOverlay<'_>) {
        let fw = self.w as f32;
        let fh = self.h as f32;
        if fw == 0.0 || fh == 0.0 || overlay.w == 0 || overlay.h == 0 {
            return;
        }
        let l = (overlay.x as f32 / fw) * 2.0 - 1.0;
        let r = ((overlay.x + overlay.w) as f32 / fw) * 2.0 - 1.0;
        let t = 1.0 - (overlay.y as f32 / fh) * 2.0;
        let b = 1.0 - ((overlay.y + overlay.h) as f32 / fh) * 2.0;
        let verts: [f32; 16] = [l, b, 0., 1., r, b, 1., 1., l, t, 0., 0., r, t, 1., 0.];
        unsafe {
            // El OSD se posiciona en píxeles del panel completo: restaurar viewport.
            (self.gl_viewport)(0, 0, self.w as GLint, self.h as GLint);
            (self.gl_enable)(GL_BLEND);
            (self.gl_blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            (self.gl_use_program)(self.prog);
            // OSD neutro: sin temperatura (negro puro preservado).
            (self.gl_uniform1f)(self.u_temp, 0.0);
            (self.gl_uniform1f)(self.u_saturation, 0.0);
            (self.gl_uniform1f)(self.u_contrast, 0.0);
            (self.gl_uniform1f)(self.u_effect, 0.0);
            (self.gl_uniform1f)(self.u_bright, 1.0);
            (self.gl_uniform1f)(self.u_osd_alpha, 1.0);
            (self.gl_active_texture)(GL_TEXTURE0);
            (self.gl_bind_texture)(GL_TEXTURE_2D, self.osd_tex);
            // Reutilización real: si este mismo overlay (geometría + hash
            // del contenido) ya está residente, no se re-sube en cada frame
            // visible de los 3 s que dura la píldora.
            let overlay_hash = Self::osd_overlay_hash(overlay.rgba);
            let already_resident = overlay_hash != 0
                && self.osd_tex_hash == overlay_hash
                && self.osd_tex_w == overlay.w
                && self.osd_tex_h == overlay.h
                && self.osd_tex_x == overlay.x
                && self.osd_tex_y == overlay.y;
            if already_resident {
                // Nada que subir: la textura ya contiene este overlay.
            } else if self.osd_tex_w != overlay.w || self.osd_tex_h != overlay.h {
                (self.gl_tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as GLint,
                    overlay.w as GLsizei,
                    overlay.h as GLsizei,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    overlay.rgba.as_ptr().cast(),
                );
                self.osd_tex_w = overlay.w;
                self.osd_tex_h = overlay.h;
            } else {
                (self.gl_tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    overlay.w as GLsizei,
                    overlay.h as GLsizei,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    overlay.rgba.as_ptr().cast(),
                );
            }
            if !already_resident {
                self.osd_tex_hash = overlay_hash;
                self.osd_tex_x = overlay.x;
                self.osd_tex_y = overlay.y;
            }
            ensure_quad_vbo(
                &mut self.last_quad_vertices,
                self.vbo,
                self.gl_bind_buffer,
                self.gl_buffer_data,
                &verts,
            );
            (self.gl_enable_vertex_attrib_array)(self.a_pos as GLuint);
            (self.gl_vertex_attrib_pointer)(
                self.a_pos as GLuint,
                2,
                GL_FLOAT,
                GL_FALSE,
                16,
                ptr::null(),
            );
            (self.gl_enable_vertex_attrib_array)(self.a_uv as GLuint);
            (self.gl_vertex_attrib_pointer)(
                self.a_uv as GLuint,
                2,
                GL_FLOAT,
                GL_FALSE,
                16,
                UV_ATTRIB_OFFSET as *const c_void,
            );
            (self.gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            (self.gl_disable)(GL_BLEND);
            // Restaurar el modo normal: el shader vuelve a emitir alpha 1.
            (self.gl_uniform1f)(self.u_osd_alpha, 0.0);
        }
    }

    /// Instala (o retira) el bezel a pantalla completa. La textura se
    /// sube una sola vez por identidad (`id`): reaplicar la misma imagen
    /// es gratis. `rgba` viene en B,G,R,A como el OSD.
    pub fn set_bezel(&mut self, bezel: Option<(&[u8], u32, u32, u64)>) {
        let Some((rgba, w, h, id)) = bezel else {
            self.bezel_active = false;
            self.bezel_id = 0;
            return;
        };
        if id == 0 || w == 0 || h == 0 || rgba.len() < (w as usize * h as usize * 4) {
            self.bezel_active = false;
            self.bezel_id = 0;
            return;
        }
        if self.bezel_active && self.bezel_id == id {
            return;
        }
        unsafe {
            (self.gl_bind_texture)(GL_TEXTURE_2D, self.bezel_tex);
            (self.gl_tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as GLint,
                w as GLsizei,
                h as GLsizei,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                rgba.as_ptr().cast(),
            );
        }
        self.bezel_tex_w = w;
        self.bezel_tex_h = h;
        self.bezel_id = id;
        self.bezel_active = true;
    }

    /// Dibuja el bezel a pantalla completa sobre el frame actual, con
    /// mezcla alpha, antes del OSD. Sin subida por frame: la textura ya
    /// está en GPU desde `set_bezel`.
    fn draw_bezel_quad(&mut self) {
        if !self.bezel_active || self.bezel_tex_w == 0 || self.bezel_tex_h == 0 {
            return;
        }
        let verts: [f32; 16] = [
            -1., -1., 0., 1., //
            1., -1., 1., 1., //
            -1., 1., 0., 0., //
            1., 1., 1., 0.,
        ];
        unsafe {
            (self.gl_viewport)(0, 0, self.w as GLint, self.h as GLint);
            (self.gl_enable)(GL_BLEND);
            (self.gl_blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            (self.gl_use_program)(self.prog);
            (self.gl_uniform1f)(self.u_temp, 0.0);
            (self.gl_uniform1f)(self.u_saturation, 0.0);
            (self.gl_uniform1f)(self.u_contrast, 0.0);
            (self.gl_uniform1f)(self.u_effect, 0.0);
            (self.gl_uniform1f)(self.u_bright, 1.0);
            (self.gl_uniform1f)(self.u_osd_alpha, 1.0);
            (self.gl_active_texture)(GL_TEXTURE0);
            (self.gl_bind_texture)(GL_TEXTURE_2D, self.bezel_tex);
            ensure_quad_vbo(
                &mut self.last_quad_vertices,
                self.vbo,
                self.gl_bind_buffer,
                self.gl_buffer_data,
                &verts,
            );
            (self.gl_enable_vertex_attrib_array)(self.a_pos as GLuint);
            (self.gl_vertex_attrib_pointer)(
                self.a_pos as GLuint,
                2,
                GL_FLOAT,
                GL_FALSE,
                16,
                ptr::null(),
            );
            (self.gl_enable_vertex_attrib_array)(self.a_uv as GLuint);
            (self.gl_vertex_attrib_pointer)(
                self.a_uv as GLuint,
                2,
                GL_FLOAT,
                GL_FALSE,
                16,
                UV_ATTRIB_OFFSET as *const c_void,
            );
            (self.gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            (self.gl_disable)(GL_BLEND);
            (self.gl_uniform1f)(self.u_osd_alpha, 0.0);
        }
    }

    /// Instala (o retira) la píldora inferior de notificación
    /// (captura de pantalla). Subida única por identidad, como el
    /// bezel; `rgba` en B,G,R,A y rect en píxeles de panel.
    pub fn set_screenshot_pill(&mut self, pill: Option<ScreenshotPill<'_>>) {
        let Some((rgba, w, h, x, y, id)) = pill else {
            self.pill_active = false;
            self.pill_id = 0;
            return;
        };
        if id == 0 || w == 0 || h == 0 || rgba.len() < (w as usize * h as usize * 4) {
            self.pill_active = false;
            self.pill_id = 0;
            return;
        }
        if self.pill_active && self.pill_id == id {
            return;
        }
        unsafe {
            (self.gl_bind_texture)(GL_TEXTURE_2D, self.pill_tex);
            if self.pill_tex_w == w && self.pill_tex_h == h {
                // Mismo tamaño (fade por alfa de la píldora): actualizar en
                // sitio sin reasignar el almacenamiento de la textura.
                (self.gl_tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    w as GLsizei,
                    h as GLsizei,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    rgba.as_ptr().cast(),
                );
            } else {
                (self.gl_tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as GLint,
                    w as GLsizei,
                    h as GLsizei,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    rgba.as_ptr().cast(),
                );
            }
        }
        self.pill_tex_w = w;
        self.pill_tex_h = h;
        self.pill_x = x;
        self.pill_y = y;
        self.pill_id = id;
        self.pill_active = true;
    }

    /// Dibuja la píldora inferior sobre el frame actual (tras el juego
    /// y el bezel, antes del OSD superior), con mezcla alpha.
    fn draw_pill_quad(&mut self) {
        if !self.pill_active || self.pill_tex_w == 0 || self.pill_tex_h == 0 {
            return;
        }
        let fw = self.w as f32;
        let fh = self.h as f32;
        let l = (self.pill_x as f32 / fw) * 2.0 - 1.0;
        let r = ((self.pill_x + self.pill_tex_w) as f32 / fw) * 2.0 - 1.0;
        let t = 1.0 - (self.pill_y as f32 / fh) * 2.0;
        let b = 1.0 - ((self.pill_y + self.pill_tex_h) as f32 / fh) * 2.0;
        let verts: [f32; 16] = [l, b, 0., 1., r, b, 1., 1., l, t, 0., 0., r, t, 1., 0.];
        unsafe {
            (self.gl_viewport)(0, 0, self.w as GLint, self.h as GLint);
            (self.gl_enable)(GL_BLEND);
            (self.gl_blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            (self.gl_use_program)(self.prog);
            (self.gl_uniform1f)(self.u_temp, 0.0);
            (self.gl_uniform1f)(self.u_saturation, 0.0);
            (self.gl_uniform1f)(self.u_contrast, 0.0);
            (self.gl_uniform1f)(self.u_effect, 0.0);
            (self.gl_uniform1f)(self.u_bright, 1.0);
            (self.gl_uniform1f)(self.u_osd_alpha, 1.0);
            (self.gl_active_texture)(GL_TEXTURE0);
            (self.gl_bind_texture)(GL_TEXTURE_2D, self.pill_tex);
            ensure_quad_vbo(
                &mut self.last_quad_vertices,
                self.vbo,
                self.gl_bind_buffer,
                self.gl_buffer_data,
                &verts,
            );
            (self.gl_enable_vertex_attrib_array)(self.a_pos as GLuint);
            (self.gl_vertex_attrib_pointer)(
                self.a_pos as GLuint,
                2,
                GL_FLOAT,
                GL_FALSE,
                16,
                ptr::null(),
            );
            (self.gl_enable_vertex_attrib_array)(self.a_uv as GLuint);
            (self.gl_vertex_attrib_pointer)(
                self.a_uv as GLuint,
                2,
                GL_FLOAT,
                GL_FALSE,
                16,
                UV_ATTRIB_OFFSET as *const c_void,
            );
            (self.gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            (self.gl_disable)(GL_BLEND);
            (self.gl_uniform1f)(self.u_osd_alpha, 0.0);
        }
    }

    /// Como `present_with_active_shader` pero componiendo el OSD en GPU
    /// sobre el mismo pipeline (`present_gpu_frame`): con overlay o sin
    /// él, la geometría y los uniformes del juego son idénticos.
    pub fn present_with_active_shader_and_osd(
        &mut self,
        src: &[u32],
        sw: u32,
        sh: u32,
        aspect: f32,
        overlay: Option<&OsdOverlay<'_>>,
    ) {
        if sw == 0 || sh == 0 || src.len() < sw as usize * sh as usize {
            return;
        }
        let (x0, y0, rw, rh) = frontend_rect(self.front_scaling, aspect, sw, sh, self.w, self.h);
        self.present_gpu_frame(src, sw, sh, x0, y0, rw, rh, 1.0, overlay);
    }

    /// Presenta textura con rectángulo destino explícito (coords píxel panel).
    /// Usado por transiciones CRT (ancho fijo, altura animada) en GPU.
    #[allow(clippy::too_many_arguments)]
    pub fn present_scaled(
        &mut self,
        src: &[u32],
        sw: u32,
        sh: u32,
        dst_x: f32,
        dst_y: f32,
        dst_w: f32,
        dst_h: f32,
    ) {
        self.present_scaled_bright(src, sw, sh, dst_x, dst_y, dst_w, dst_h, 1.0);
    }

    /// Presenta con rectángulo destino y brillo uniforme (shader uBright).
    /// `brightness=1.0` normal; >1.0 realce sutil para transición CRT.
    #[allow(clippy::too_many_arguments)]
    pub fn present_scaled_bright(
        &mut self,
        src: &[u32],
        sw: u32,
        sh: u32,
        dst_x: f32,
        dst_y: f32,
        dst_w: f32,
        dst_h: f32,
        brightness: f32,
    ) {
        self.present_scaled_bright_phosphor(
            src, sw, sh, dst_x, dst_y, dst_w, dst_h, brightness, 0.0,
        );
    }

    /// Presenta con brillo y fósforo CRT (uPhosphor 0..1 mezcla a blanco).
    #[allow(clippy::too_many_arguments)]
    pub fn present_scaled_bright_phosphor(
        &mut self,
        src: &[u32],
        sw: u32,
        sh: u32,
        dst_x: f32,
        dst_y: f32,
        dst_w: f32,
        dst_h: f32,
        brightness: f32,
        phosphor: f32,
    ) {
        if sw == 0 || sh == 0 || src.len() < sw as usize * sh as usize {
            return;
        }
        unsafe {
            // Viewport siempre completo en el camino no-shader: el último
            // pase del shader lo deja fijado al rect del juego y sin esto
            // la UI volvería encogida en ese rect sobre el frame anterior.
            (self.gl_viewport)(0, 0, self.w as GLint, self.h as GLint);
            (self.gl_clear_color)(0.0, 0.0, 0.0, 1.0);
            (self.gl_clear)(GL_COLOR_BUFFER_BIT);
            (self.gl_bind_texture)(GL_TEXTURE_2D, self.tex);
            if self.tex_w != sw || self.tex_h != sh {
                (self.gl_tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as GLint,
                    sw as GLsizei,
                    sh as GLsizei,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    src.as_ptr().cast(),
                );
                self.tex_w = sw;
                self.tex_h = sh;
            } else {
                (self.gl_tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    sw as GLsizei,
                    sh as GLsizei,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    src.as_ptr().cast(),
                );
            }
            // shader limpio: temperatura multiplicativa `uTemp` + brillo `uBright`.
            // `uTex` (sampler2D) NO se sobrescribe con floats; `phosphor` sigue siendo no-op.
            let _ = phosphor;
            (self.gl_uniform1f)(self.u_bright, brightness.clamp(0.0, 1.5));
            (self.gl_uniform1f)(self.u_temp, self.temp);
            (self.gl_uniform1f)(self.u_saturation, self.saturation);
            (self.gl_uniform1f)(self.u_contrast, self.contrast);
            // Transiciones, HUD de depuración y UI del launcher: sin
            // efecto LCD aunque quede un `front_effect` de la sesión.
            self.set_effect_uniforms(sw, sh, dst_x, dst_y, dst_w, dst_h, 0);
            let verts = game_quad_verts(dst_x, dst_y, dst_w, dst_h, self.w, self.h);
            ensure_quad_vbo(
                &mut self.last_quad_vertices,
                self.vbo,
                self.gl_bind_buffer,
                self.gl_buffer_data,
                &verts,
            );
            (self.gl_vertex_attrib_pointer)(
                self.a_pos as GLuint,
                2,
                GL_FLOAT,
                GL_FALSE,
                16,
                ptr::null(),
            );
            (self.gl_vertex_attrib_pointer)(
                self.a_uv as GLuint,
                2,
                GL_FLOAT,
                GL_FALSE,
                16,
                UV_ATTRIB_OFFSET as *const c_void,
            );
            (self.gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            (self.egl_swap_buffers)(self.display, self.surface);
        }
    }

    /// Presenta `pixels` (`0x00RRGGBB`, `sw`×`sh`) a pantalla completa
    /// (0.0, 0.0, `self.w`, `self.h`) con `brightness` real (`uBright`,
    /// clamp 0.0..=1.5; 1.0 = sin cambio). Sube con `glTexSubImage2D`
    /// `GL_RGBA` + `GL_UNSIGNED_BYTE`; shader hace swap `c.bgr`.
    #[allow(dead_code)]
    pub fn present_framebuffer(&mut self, pixels: &[u32], sw: u32, sh: u32, brightness: f32) {
        self.present_scaled_bright(
            pixels,
            sw,
            sh,
            0.0,
            0.0,
            self.w as f32,
            self.h as f32,
            brightness.clamp(0.0, 1.5),
        );
    }

    /// Presenta `pixels` escalando `(self.w, self.h)` por `scale` centrado en
    /// `(self.w*0.5, self.h*0.5)`; `scale=1.0` = pantalla completa sin zoom.
    /// `brightness.clamp(0.0, 1.5)`. Delega en `present_scaled_bright`.
    pub fn present_framebuffer_zoom(
        &mut self,
        pixels: &[u32],
        sw: u32,
        sh: u32,
        scale: f32,
        brightness: f32,
    ) {
        let zw = self.w as f32 * scale;
        let zh = self.h as f32 * scale;
        let zx = (self.w as f32 * 0.5) - zw * 0.5;
        let zy = (self.h as f32 * 0.5) - zh * 0.5;
        self.present_scaled_bright(pixels, sw, sh, zx, zy, zw, zh, brightness.clamp(0.0, 1.5));
    }

    /// Restaura el estado GL básico al devolver el control a la UI:
    /// viewport a pantalla completa (el shader lo deja en el rect del
    /// juego), framebuffer por defecto, programa limpio y scissor off.
    /// Sin swap: el siguiente present ya dibuja con el estado correcto.
    pub fn reset_gl_state_for_ui(&mut self) {
        unsafe {
            (self.gl_viewport)(0, 0, self.w as GLint, self.h as GLint);
            if let Some(bind_fb) = self.gl_bind_framebuffer {
                bind_fb(GL_FRAMEBUFFER, 0);
            }
            (self.gl_use_program)(self.prog);
            (self.gl_disable)(0x0C11 /* GL_SCISSOR_TEST */);
        }
    }

    pub fn close(&mut self) {
        self.clear_shader();
        unsafe {
            (self.gl_delete_textures)(1, &self.tex);
            (self.gl_delete_textures)(1, &self.osd_tex);
            (self.gl_delete_textures)(1, &self.bezel_tex);
            (self.gl_delete_textures)(1, &self.pill_tex);
            (self.gl_delete_buffers)(1, &self.vbo);
            (self.egl_make_current)(self.display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            (self.egl_terminate)(self.display);
        }
        self.display = EGL_NO_DISPLAY;
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        if self.display != EGL_NO_DISPLAY {
            self.close();
        }
    }
}

/// Adapter fino a tupla `f32` sobre el algoritmo único
/// `start_gfx::Rect::fit_aspect` (el `frontend_rect` y sus tests siguen
/// en coordenadas de coma flotante de la cadena GPU).
fn fit_rect(aspect: f32, out_w: u32, out_h: u32) -> (f32, f32, f32, f32) {
    let rect = start_gfx::Rect::fit_aspect(aspect, out_w, out_h);
    (rect.x as f32, rect.y as f32, rect.w as f32, rect.h as f32)
}

/// Rectángulo según `Screen Scaling`. Los cuatro modos se aplican sobre el
/// panel `out_w × out_h`:
/// - `0` Original: mayor factor entero de escala (`(out_w / sw).min(out_h / sh)`)
///   centrado; escalado entero pixel-perfect (1:1 de píxeles).
/// - `1` Aspect: ajusta el frame al aspecto declarado por el core (`fit_rect`).
/// - `2` Cropped: cobertura (`cover`) que mantiene la proporción sin deformar
///   y recorta los bordes sobrantes.
/// - `3` Fullscreen: ocupa todo el panel estirado.
///
/// No se toca el swap.
fn frontend_rect(
    scaling: u8,
    aspect: f32,
    sw: u32,
    sh: u32,
    out_w: u32,
    out_h: u32,
) -> (f32, f32, f32, f32) {
    match scaling {
        0 => {
            // Original: escala entera pixel-perfect y centra el frame.
            if sw > out_w || sh > out_h {
                return fit_rect(aspect, out_w, out_h);
            }
            let scale = (out_w / sw).min(out_h / sh).max(1);
            let w = sw * scale;
            let h = sh * scale;
            (
                ((out_w as f32 - w as f32) * 0.5).round(),
                ((out_h as f32 - h as f32) * 0.5).round(),
                w as f32,
                h as f32,
            )
        }
        1 => fit_rect(aspect, out_w, out_h),
        2 => {
            // Cropped: cover, mantiene la proporción sin deformar y recorta.
            if out_w as f32 / out_h as f32 > aspect {
                let w = out_w as f32;
                let h = (w / aspect).round();
                (
                    ((out_w as f32 - w) * 0.5).round(),
                    ((out_h as f32 - h) * 0.5).round(),
                    w,
                    h,
                )
            } else {
                let h = out_h as f32;
                let w = (h * aspect).round();
                (
                    ((out_w as f32 - w) * 0.5).round(),
                    ((out_h as f32 - h) * 0.5).round(),
                    w,
                    h,
                )
            }
        }
        3 => (0.0, 0.0, out_w as f32, out_h as f32),
        _ => fit_rect(aspect, out_w, out_h),
    }
}

/// ¿Hay que re-subir el quad a la GPU? Sí si aún no se subió nada
/// (`None`) o si los vértices nuevos difieren de los cacheados; no si
/// son exactamente los mismos 16 valores (64 B) ya presentes en el VBO.
fn quad_needs_upload(cached: Option<&[f32; 16]>, new: &[f32; 16]) -> bool {
    cached != Some(new)
}

/// Única subida de vértices al VBO compartido tras `Gpu::open`: enlaza
/// el buffer y llama a `glBufferData` (`STATIC_DRAW`, 64 B) sólo si
/// [`quad_needs_upload`] lo decide, actualizando la caché. Los
/// llamadores conservan intactos su `glVertexAttribPointer` por uso
/// (cada programa/pase puede tener otra ubicación de atributo: la
/// caché guarda el *contenido* del buffer, no el estado de attribs).
/// Pasar los campos del `Gpu` como argumentos (función libre, no
/// método) permite usarla dentro de `present_gpu_frame` también con
/// la cadena de shaders activa, donde `self.shader` está prestado.
/// En estacionario (mismo quad frame tras frame, sin otro quad
/// intermedio distinto) no hay rellamada al driver por frame.
fn ensure_quad_vbo(
    last_vertices: &mut Option<[f32; 16]>,
    vbo: GLuint,
    gl_bind_buffer: unsafe extern "C" fn(GLenum, GLuint),
    gl_buffer_data: unsafe extern "C" fn(GLenum, isize, *const c_void, GLenum),
    verts: &[f32; 16],
) {
    unsafe {
        gl_bind_buffer(GL_ARRAY_BUFFER, vbo);
        if quad_needs_upload(last_vertices.as_ref(), verts) {
            gl_buffer_data(
                GL_ARRAY_BUFFER,
                (verts.len() * 4) as isize,
                verts.as_ptr().cast(),
                GL_STATIC_DRAW,
            );
            *last_vertices = Some(*verts);
        }
    }
}

/// Vértices NDC del quad del juego para un rect destino en píxeles del
/// panel (strip: pos+uv por vértice). Única fuente de geometría del
/// camino GPU: con OSD y sin OSD salen exactamente los mismos vértices.
fn game_quad_verts(
    dst_x: f32,
    dst_y: f32,
    dst_w: f32,
    dst_h: f32,
    panel_w: u32,
    panel_h: u32,
) -> [f32; 16] {
    let fw = panel_w as f32;
    let fh = panel_h as f32;
    let l = (dst_x / fw) * 2.0 - 1.0;
    let r = ((dst_x + dst_w) / fw) * 2.0 - 1.0;
    let t = 1.0 - (dst_y / fh) * 2.0;
    let b = 1.0 - ((dst_y + dst_h) / fh) * 2.0;
    [l, b, 0., 1., r, b, 1., 1., l, t, 0., 0., r, t, 1., 0.]
}

/// Quad a pantalla completa para los pases de usuario, con el dominio UV de
/// NextUI (`generic_video.c`): `v=1` en el vértice superior, `v=0` abajo.
/// Así cada pase conserva el dominio de su textura de entrada (en la
/// subida, `v=0` es la fila superior del core; en un FBO, `v=0` es la
/// inferior del framebuffer ya renderizado) sin flip alguno.
fn shader_pass_verts() -> [f32; 16] {
    [
        -1., -1., 0., 0., 1., -1., 1., 0., -1., 1., 0., 1., 1., 1., 1., 1.,
    ]
}

/// Quad del pase final interno: mismas posiciones que
/// [`game_quad_verts`] para el rect destino, con la V invertida para que el
/// flip del vertex shader del programa final componga una sola inversión
/// neta sobre el dominio FBO.
fn final_quad_verts(dst_x: f32, dst_y: f32, dst_w: f32, dst_h: f32, w: u32, h: u32) -> [f32; 16] {
    let mut verts = game_quad_verts(dst_x, dst_y, dst_w, dst_h, w, h);
    for i in [3usize, 7, 11, 15] {
        verts[i] = 1.0 - verts[i];
    }
    verts
}

/// Rect destino tras un zoom `scale` centrado en el rect dado
/// (`scale=1.0` es la identidad: el mismo rect que sin OSD ni zoom).
fn zoomed_dst_rect(rect: (f32, f32, f32, f32), scale: f32) -> (f32, f32, f32, f32) {
    let (x, y, w, h) = rect;
    let zw = w * scale;
    let zh = h * scale;
    ((x + w * 0.5) - zw * 0.5, (y + h * 0.5) - zh * 0.5, zw, zh)
}

type GlInfoLogFn = unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut u8);

/// Texto de un infoLog GL: hasta el primer NUL, sin espacios extremos.
fn info_log_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

fn fetch_info_log(get: Option<GlInfoLogFn>, id: GLuint) -> String {
    let Some(get) = get else {
        return String::new();
    };
    let mut buf = [0u8; 512];
    let mut len: GLsizei = 0;
    unsafe {
        get(
            id,
            buf.len() as GLsizei,
            ptr::addr_of_mut!(len),
            buf.as_mut_ptr(),
        );
    }
    info_log_string(&buf)
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_prog(
    create_shader: unsafe extern "C" fn(GLenum) -> GLuint,
    shader_source: unsafe extern "C" fn(GLuint, GLsizei, *const *const c_char, *const GLint),
    compile_shader: unsafe extern "C" fn(GLuint),
    get_shaderiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    get_shader_info_log: Option<GlInfoLogFn>,
    create_program: unsafe extern "C" fn() -> GLuint,
    attach_shader: unsafe extern "C" fn(GLuint, GLuint),
    link_program: unsafe extern "C" fn(GLuint),
    get_programiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    get_program_info_log: Option<GlInfoLogFn>,
    label: &str,
    vs: &[u8],
    fs: &[u8],
) -> Result<GLuint, String> {
    unsafe fn comp(
        create_shader: unsafe extern "C" fn(GLenum) -> GLuint,
        shader_source: unsafe extern "C" fn(GLuint, GLsizei, *const *const c_char, *const GLint),
        compile_shader: unsafe extern "C" fn(GLuint),
        get_shaderiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
        get_info_log: Option<GlInfoLogFn>,
        label: &str,
        kind: GLenum,
        src: &[u8],
    ) -> Result<GLuint, String> {
        let s = create_shader(kind);
        let p = src.as_ptr().cast();
        shader_source(s, 1, &p, ptr::null());
        compile_shader(s);
        let mut ok = 0;
        get_shaderiv(s, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let stage = if kind == GL_VERTEX_SHADER {
                "vertex"
            } else {
                "fragment"
            };
            let log = fetch_info_log(get_info_log, s);
            return Err(if log.is_empty() {
                format!("{label}: {stage} shader compile failed")
            } else {
                format!("{label}: {stage} shader compile failed: {log}")
            });
        }
        Ok(s)
    }
    let vs = comp(
        create_shader,
        shader_source,
        compile_shader,
        get_shaderiv,
        get_shader_info_log,
        label,
        GL_VERTEX_SHADER,
        vs,
    )?;
    let fs = comp(
        create_shader,
        shader_source,
        compile_shader,
        get_shaderiv,
        get_shader_info_log,
        label,
        GL_FRAGMENT_SHADER,
        fs,
    )?;
    let p = create_program();
    attach_shader(p, vs);
    attach_shader(p, fs);
    link_program(p);
    let mut ok = 0;
    get_programiv(p, GL_LINK_STATUS, &mut ok);
    if ok == 0 {
        let log = fetch_info_log(get_program_info_log, p);
        return Err(if log.is_empty() {
            format!("{label}: program link failed")
        } else {
            format!("{label}: program link failed: {log}")
        });
    }
    Ok(p)
}

fn uniform(
    get: unsafe extern "C" fn(GLuint, *const c_char) -> GLint,
    program: GLuint,
    name: &str,
) -> GLint {
    let Ok(name) = CString::new(name) else {
        return -1;
    };
    unsafe { get(program, name.as_ptr()) }
}

fn attrib(
    get: unsafe extern "C" fn(GLuint, *const c_char) -> GLint,
    program: GLuint,
    names: &[&str],
) -> GLint {
    names
        .iter()
        .find_map(|name| {
            let location = uniform(get, program, name);
            (location >= 0).then_some(location)
        })
        .unwrap_or(-1)
}

fn set_uniform2f(
    set: unsafe extern "C" fn(GLint, GLfloat, GLfloat),
    location: GLint,
    x: f32,
    y: f32,
) {
    if location >= 0 {
        unsafe { set(location, x, y) };
    }
}

/// Separa stages RetroArch (`#pragma stage` o `#ifdef VERTEX`) y construye un
/// par vertex/fragment GLES2 con los uniformes que el `.glsl` no declare.
fn build_sources(source: &str, params: &[ShaderParam]) -> (String, String, Vec<String>) {
    let (raw_vertex, raw_fragment) = split_stages(source);
    let vertex = if raw_vertex.trim().is_empty() {
        default_vertex_source()
    } else {
        let mut out = builtin_uniforms(&raw_vertex, params);
        out.push_str(&strip_version(&raw_vertex));
        out
    };
    let (fragment, samplers) = prepare_fragment(&raw_fragment, params);
    (vertex, fragment, samplers)
}

fn split_stages(source: &str) -> (String, String) {
    let mut vertex = String::new();
    let mut fragment = String::new();
    // `None` = código común (sólo fragment); `Some(true)` = vertex.
    let mut stage: Option<bool> = None;
    // Profundidad de `#if` internos dentro de un stage RetroArch.
    let mut depth = 0usize;
    for line in source.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("#pragma") {
            let rest = rest.trim_start();
            if let Some(directive) = rest.strip_prefix("stage") {
                stage = Some(directive.trim().starts_with("vertex"));
                continue;
            }
            if rest.starts_with("parameter") || rest.starts_with("format") {
                continue;
            }
        }
        if lower.starts_with("#version") {
            continue;
        }
        let stage_directive = depth == 0
            && if stage.is_some() {
                lower.starts_with("#else")
                    || lower.starts_with("#elif")
                    || lower.starts_with("#endif")
            } else {
                lower.starts_with("#ifdef vertex")
                    || lower.starts_with("#if defined(vertex)")
                    || lower.starts_with("#ifdef fragment")
                    || lower.starts_with("#if defined(fragment)")
            };
        if stage_directive {
            if lower.starts_with("#else") || lower.starts_with("#elif") {
                stage = stage.map(|vertex| !vertex);
                if lower.starts_with("#elif") {
                    stage = Some(lower.contains("vertex"));
                }
            } else if lower.starts_with("#endif") {
                stage = None;
            } else {
                stage = Some(lower.contains("vertex"));
            }
            continue;
        }
        if lower.starts_with("#if") || lower.starts_with("#ifdef") || lower.starts_with("#ifndef") {
            depth += 1;
        } else if lower.starts_with("#endif") && depth > 0 {
            depth -= 1;
        }
        if stage == Some(true) {
            vertex.push_str(line);
            vertex.push('\n');
        } else {
            fragment.push_str(line);
            fragment.push('\n');
            // Los `#define` de la sección común (antes de cualquier guard de
            // stage) también valen en el vertex (preludio estilo Cg, p. ej.
            // los alias `float2`/`float4` de scale3x).
            if stage.is_none() && line.trim_start().starts_with("#define") {
                vertex.push_str(line);
                vertex.push('\n');
            }
        }
    }
    (vertex, fragment)
}

/// `true` si el GLSL declara `FrameCount` como entero (RetroArch lo hace).
fn is_int_uniform(source: &str, name: &str) -> bool {
    source.lines().any(|line| {
        let line = line.trim();
        line.starts_with("uniform") && has_word(line, "int") && has_word(line, name)
    })
}

fn default_vertex_source() -> String {
    let mut source = String::from(
        "attribute vec2 aPosition;attribute vec2 aTexCoord;varying vec2 vTexCoord;varying vec2 vUv;",
    );
    source.push_str(&builtin_uniforms("", &[]));
    source.push_str(
        "void main(){vTexCoord=aTexCoord;vUv=aTexCoord;gl_Position=vec4(aPosition,0.0,1.0);}\n",
    );
    source
}

fn builtin_uniforms(source: &str, params: &[ShaderParam]) -> String {
    let mut header = String::new();
    for (name, kind) in [
        ("OutputSize", "vec2"),
        ("TextureSize", "vec2"),
        ("InputSize", "vec2"),
        ("OrigTextureSize", "vec2"),
        ("OrigInputSize", "vec2"),
        ("FrameDirection", "int"),
        ("FrameCount", "float"),
        ("uBright", "float"),
        ("uTemp", "float"),
        ("uSaturation", "float"),
        ("uContrast", "float"),
    ] {
        if !has_word(source, name) {
            header.push_str(&format!("uniform {kind} {name};\n"));
        }
    }
    for param in params {
        if is_name(&param.name) && !has_word(source, &param.name) {
            header.push_str(&format!("uniform float {};\n", param.name));
        }
    }
    header
}

fn prepare_fragment(source: &str, params: &[ShaderParam]) -> (String, Vec<String>) {
    let source = strip_version(source);
    let mut samplers: Vec<String> = ["s0", "uTex", "tex", "tex0", "Texture", "texture"]
        .iter()
        .filter(|name| has_word(&source, name))
        .map(|name| (*name).to_owned())
        .collect();
    if samplers.is_empty() {
        samplers.push("s0".to_owned());
    }
    let mut header = String::from(
        "#ifdef GL_FRAGMENT_PRECISION_HIGH\nprecision highp float;\n#else\nprecision mediump float;\n#endif\n",
    );
    if !source
        .lines()
        .any(|line| line.trim().starts_with("#define PARAMETER_UNIFORM"))
    {
        header.push_str("#define PARAMETER_UNIFORM 1\n");
    }
    header.push_str(&builtin_uniforms(&source, params));
    if !has_word(&source, "vTexCoord") && !has_word(&source, "vUv") {
        header.push_str("varying vec2 vTexCoord;");
    }
    if !samplers.iter().any(|name| has_declaration(&source, name)) {
        header.push_str("uniform sampler2D s0;");
    }
    let body = source
        .replace("texture2D(", "startSample(")
        .replace("COMPAT_TEXTURE(", "startSample(")
        .replace("round(", "startRound(");
    if body.contains("startSample(") {
        header.push_str(
            "vec4 startSample(sampler2D s,vec2 uv){vec4 c=texture2D(s,uv);return vec4(c.b,c.g,c.r,c.a);}",
        );
    }
    if body.contains("startRound(") {
        // `round()` es ES 3.00; en GLES2 se sustituye por floor(x + 0.5).
        header.push_str(
            "float startRound(float x){return floor(x+0.5);}\
             vec2 startRound(vec2 x){return floor(x+0.5);}\
             vec3 startRound(vec3 x){return floor(x+0.5);}\
             vec4 startRound(vec4 x){return floor(x+0.5);}",
        );
    }
    // La cabecera nunca debe terminar en la misma línea que un `#define`
    // inicial del cuerpo (p. ej. lineas comunes Cg de scale3x): en GLES2
    // toda directiva necesita su propia línea ("Typename expected, found
    // '#'" en Mali al concatenar `;` + `#define`).
    if !header.ends_with('\n') {
        header.push('\n');
    }
    (format!("{header}{body}\n"), samplers)
}

fn strip_version(source: &str) -> String {
    source
        .lines()
        .filter(|line| !line.trim().to_ascii_lowercase().starts_with("#version"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn has_declaration(source: &str, name: &str) -> bool {
    source.lines().any(|line| {
        let line = line.trim();
        line.starts_with("uniform") && line.contains("sampler2D") && has_word(line, name)
    })
}

fn has_word(source: &str, name: &str) -> bool {
    source.match_indices(name).any(|(index, _)| {
        let before = source[..index].chars().next_back();
        let after = source[index + name.len()..].chars().next();
        let boundary = |c: Option<char>| !c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        boundary(before) && boundary(after)
    })
}

fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pacer::{CORE_SYNC_AUTO, CORE_SYNC_NATIVE, CORE_SYNC_SCREEN};

    #[test]
    fn swap_interval_is_zero_only_below_55hz() {
        assert_eq!(swap_interval_for_fps(50.0, CORE_SYNC_AUTO, "SNES"), 0);
        assert_eq!(swap_interval_for_fps(54.99, CORE_SYNC_AUTO, "SNES"), 0);
        assert_eq!(swap_interval_for_fps(55.0, CORE_SYNC_AUTO, "SNES"), 1);
        assert_eq!(swap_interval_for_fps(59.73, CORE_SYNC_AUTO, "SNES"), 1);
        assert_eq!(swap_interval_for_fps(60.09, CORE_SYNC_AUTO, "SNES"), 1);
        assert_eq!(swap_interval_for_fps(f64::NAN, CORE_SYNC_AUTO, "SNES"), 1);
        assert_eq!(swap_interval_for_fps(0.0, CORE_SYNC_AUTO, "SNES"), 1);
    }

    #[test]
    fn swap_interval_is_zero_for_ps_auto_and_one_for_other_ps_sync_modes() {
        // PS + Auto: cadencia nominal del core (sin bloqueo de panel).
        for tag in ["PS", "ps", "Ps"] {
            assert_eq!(swap_interval_for_fps(59.94, CORE_SYNC_AUTO, tag), 0);
            // Screen/Native son elecciones explícitas: siguen bloqueando
            // en el panel como antes (Screen) o al menos mantienen el
            // vsync del pipeline (Native).
            assert_eq!(swap_interval_for_fps(59.94, CORE_SYNC_SCREEN, tag), 1);
            assert_eq!(swap_interval_for_fps(59.94, CORE_SYNC_NATIVE, tag), 1);
        }
        // La excepción no se filtra a otros sistemas con el mismo fps.
        assert_eq!(swap_interval_for_fps(59.94, CORE_SYNC_AUTO, "SNES"), 1);
        assert_eq!(swap_interval_for_fps(60.0988, CORE_SYNC_AUTO, "GBA"), 1);
    }

    #[test]
    fn present_path_never_forces_a_flush_per_frame() {
        // Sin GPU real ni mock de GL no se puede observar la llamada en
        // ejecución; se vigila la fuente: la ruta de presentación no
        // debe volver a cargar ni invocar el vaciado forzado por frame
        // (sincroniza `eglSwapBuffers` con su intervalo). Las agujas se
        // parten para no encontrarse a sí mismas en esta misma prueba.
        let source = include_str!("gpu.rs");
        let field = ["gl", "_finish"].concat();
        let symbol = ["gl", "Finish"].concat();
        assert!(
            !source.contains(&field),
            "la ruta de present no debe forzar el vaciado por frame"
        );
        assert!(
            !source.contains(&symbol),
            "la ruta de present no debe forzar el vaciado por frame"
        );
    }

    #[test]
    fn screenshot_pill_reuses_texture_when_size_is_unchanged() {
        // Guardián por fuente: el fade de la píldora de captura reenvía la
        // misma textura en cada paso de alfa; con el mismo tamaño debe
        // actualizar con SubImage (sin reasignar almacenamiento) y expirar
        // solo con flags (sin glDeleteTextures ni flush en este camino).
        let source = include_str!("gpu.rs");
        let start = source.find("pub fn set_screenshot_pill").unwrap();
        let end = source[start..].find("\n    fn draw_pill_quad").unwrap() + start;
        let body = &source[start..end];
        assert!(
            body.contains("gl_tex_sub_image_2d"),
            "mismo tamaño: actualización in situ sin reasignar"
        );
        assert!(
            body.contains("pill_tex_w == w && self.pill_tex_h == h")
                || body.contains("pill_tex_w == w"),
            "la reutilización debe estar condicionada al mismo tamaño"
        );
        let delete_call = ["gl_delete", "_textures"].concat();
        assert!(
            !body.contains(&delete_call),
            "expirar la píldora no debe borrar texturas en el frame de cierre"
        );
    }

    #[test]
    fn osd_overlay_hash_is_stable_and_content_sensitive() {
        // La identidad residente depende del contenido exacto: mismo RGBA ->
        // mismo hash (sin re-subir); un píxel cambiado -> hash distinto
        // (se re-sube solo cuando la píldora cambia de valor).
        let base = vec![42u8; 400];
        let mut changed = base.clone();
        changed[123] = 43;
        assert_eq!(Gpu::osd_overlay_hash(&base), Gpu::osd_overlay_hash(&base));
        assert_ne!(
            Gpu::osd_overlay_hash(&base),
            Gpu::osd_overlay_hash(&changed)
        );
        assert_ne!(Gpu::osd_overlay_hash(&base), 0);
    }

    #[test]
    fn quad_upload_is_skipped_only_when_vertices_are_unchanged() {
        let verts = game_quad_verts(85.5, 0.0, 549.0, 480.0, 720, 480);
        let other = game_quad_verts(0.0, 0.0, 720.0, 480.0, 720, 480);
        assert!(quad_needs_upload(None, &verts), "sin caché: primera subida");
        assert!(
            !quad_needs_upload(Some(&verts), &verts),
            "mismos vértices: sin re-subida por frame"
        );
        assert!(
            quad_needs_upload(Some(&other), &verts),
            "geometría distinta (p. ej. otro quad intermedio): re-subir"
        );
    }

    #[test]
    fn present_gpu_frame_has_no_direct_buffer_upload() {
        // Guardián por fuente, análogo a `present_path_never_forces_a_flush_per_frame`:
        // el cuerpo de `present_gpu_frame` (ruta simple y ruta con cadena
        // de shaders) no debe contener la llamada directa de subida; debe
        // pasar por `ensure_quad_vbo`, que es quien la contiene y sólo
        // bajo la condición de cambio (`quad_needs_upload`). Las agujas se
        // parten para no encontrarse a sí mismas en esta misma prueba.
        let source = include_str!("gpu.rs");
        let slice = |start_marker: &str, end_marker: &str| {
            let start = source.find(start_marker).unwrap();
            let end = source[start..].find(end_marker).unwrap() + start;
            &source[start..end]
        };
        let direct_call = ["(self.gl", "_buffer_data)("].concat();
        let present = slice("fn present_gpu_frame", "\n    pub fn present(");
        assert!(
            !present.contains(&direct_call),
            "present_gpu_frame no debe subir vértices directamente por frame"
        );
        assert!(
            present.contains("ensure_quad_vbo"),
            "present_gpu_frame debe usar la subida cacheada"
        );
        let helper_end = "\nfn game_quad_verts";
        let helper = slice("fn ensure_quad_vbo", helper_end);
        let helper_call = ["gl", "_buffer_data("].concat();
        assert!(
            helper.contains(&helper_call),
            "el helper sí contiene la subida al VBO"
        );
        assert!(
            helper.contains("quad_needs_upload"),
            "el helper sólo sube cuando la geometría cambió"
        );
    }

    #[test]
    fn screen_effect_modes_clamp_to_the_four_lcd_modes() {
        assert_eq!(MAX_SCREEN_EFFECT, 3);
        for mode in 0..=3u8 {
            assert_eq!(clamp_screen_effect(mode), mode);
        }
        assert_eq!(clamp_screen_effect(4), 3);
        assert_eq!(clamp_screen_effect(u8::MAX), 3);
    }

    #[test]
    fn base_fs_uses_highp_guard_and_fragcoord_cells() {
        // El moiré vertical del LCD3x nacía de derivar la fase de `vUv` en
        // `mediump` (fp16): la celda ahora se ancla a `gl_FragCoord` con
        // `highp` si el driver lo soporta, y `vUv` solo muestrea la textura.
        let source = include_str!("gpu.rs");
        let start = source.find("let fs_src = b\"").unwrap();
        let end = source[start..].find("let prog = make_prog(").unwrap() + start;
        let fs = &source[start..end];
        assert!(
            fs.contains("#ifdef GL_FRAGMENT_PRECISION_HIGH"),
            "FS base con guard de precisión: {fs}"
        );
        assert!(fs.contains("precision highp float;"), "FS base: {fs}");
        assert!(
            fs.contains("(gl_FragCoord.xy-uDstOrigin)*(uSrcSize/dstSize)"),
            "celda desde el fragmento: {fs}"
        );
        assert!(fs.contains("fract(cell)"), "fase por celda: {fs}");
        assert!(
            !fs.contains("vUv*uSrcSize"),
            "la fase ya no sale de la interpolación de vUv: {fs}"
        );
        // Constantes suaves de NextUI (lcd3x.glsl), no las ±20% anteriores.
        assert!(
            fs.contains("(6.0+sin(f.y*6.283185307))/7.0"),
            "yfactor NextUI: {fs}"
        );
        assert!(
            fs.contains("(24.0+sin(f.x*6.283185307+vec3(0.0,0.0,-3.14159274)))/25.0"),
            "xfactors NextUI: {fs}"
        );
    }

    #[test]
    fn external_shader_header_uses_the_highp_guard() {
        let source = r#"
uniform sampler2D s0;
varying vec2 vTexCoord;
void main(){ gl_FragColor = texture2D(s0, vTexCoord); }
"#;
        let (_vertex, fragment, _samplers) = build_sources(source, &[]);
        assert!(
            fragment.starts_with("#ifdef GL_FRAGMENT_PRECISION_HIGH\nprecision highp float;"),
            "el header arranca con el guard highp: {fragment}"
        );
        assert!(
            fragment.contains("#else\nprecision mediump float;\n#endif"),
            "fallback mediump tras el guard: {fragment}"
        );
    }

    #[test]
    fn gba_frontend_rect_is_exactly_720x480() {
        // 240x160 a aspecto 1.5 rellena el panel 720x480 sin márgenes en
        // los modos Aspect (1, el defecto) y Original (0, entero x3).
        for scaling in [0, 1] {
            assert_eq!(
                frontend_rect(scaling, 1.5, 240, 160, 720, 480),
                (0.0, 0.0, 720.0, 480.0),
                "scaling {scaling}"
            );
        }
    }

    #[test]
    fn game_quad_verts_are_the_same_with_and_without_osd() {
        // La geometría del juego sale de una única fuente: el mismo rect
        // destino produce exactamente los mismos vértices lo lleve el
        // overlay encima o no (el overlay solo dibuja después).
        let rect = (85.5, 0.0, 549.0, 480.0);
        let with_osd = game_quad_verts(rect.0, rect.1, rect.2, rect.3, 720, 480);
        let without_osd = game_quad_verts(rect.0, rect.1, rect.2, rect.3, 720, 480);
        assert_eq!(with_osd, without_osd);
        // Panel completo = NDC exacto.
        assert_eq!(
            game_quad_verts(0.0, 0.0, 720.0, 480.0, 720, 480),
            [-1., -1., 0., 1., 1., -1., 1., 1., -1., 1., 0., 0., 1., 1., 1., 0.]
        );
        // Borde izquierdo centrado del rect de arriba.
        assert!((with_osd[0] - ((85.5f32 / 720.0) * 2.0 - 1.0)).abs() < 1e-6);
    }

    #[test]
    fn zoomed_dst_rect_identity_and_centered_shrink() {
        let rect = (100.0, 40.0, 520.0, 400.0);
        assert_eq!(zoomed_dst_rect(rect, 1.0), rect);
        let (x, y, w, h) = zoomed_dst_rect(rect, 0.5);
        assert_eq!((w, h), (260.0, 200.0));
        assert_eq!((x, y), (230.0, 140.0));
    }

    #[test]
    fn frontend_original_is_integer_pixel_perfect() {
        // NES 256x224 -> 2x = 512x448 centrado en el panel 720x480.
        assert_eq!(
            frontend_rect(0, 4.0 / 3.0, 256, 224, 720, 480),
            (104.0, 16.0, 512.0, 448.0)
        );
        // GBA 240x160 -> 3x = 720x480 (rellena el panel).
        assert_eq!(
            frontend_rect(0, 1.5, 240, 160, 720, 480),
            (0.0, 0.0, 720.0, 480.0)
        );
        // Frame más grande que el panel -> fallback a `fit_rect`.
        assert_eq!(
            frontend_rect(0, 4.0 / 3.0, 1280, 960, 720, 480),
            fit_rect(4.0 / 3.0, 720, 480)
        );
        // Original nunca colapsa con Aspect.
        assert_ne!(
            frontend_rect(0, 4.0 / 3.0, 256, 224, 720, 480),
            frontend_rect(1, 4.0 / 3.0, 256, 224, 720, 480)
        );
    }

    #[test]
    fn frontend_aspect_cropped_and_fullscreen_rects() {
        // 1 = Aspect: mantiene la proporción del core (4:3 -> 640x480 en 720x480).
        assert_eq!(
            frontend_rect(1, 4.0 / 3.0, 256, 224, 720, 480),
            fit_rect(4.0 / 3.0, 720, 480)
        );
        // 2 = Cropped: cover sin deformar; 4:3 en 720x480 -> 720x540 con recorte.
        assert_eq!(
            frontend_rect(2, 4.0 / 3.0, 256, 224, 720, 480),
            (0.0, -30.0, 720.0, 540.0)
        );
        // 3 = Fullscreen: estira el frame a todo el panel.
        assert_eq!(
            frontend_rect(3, 1.0, 256, 224, 720, 480),
            (0.0, 0.0, 720.0, 480.0)
        );
    }

    #[test]
    fn glsl_sources_are_injected_without_duplicate_declarations() {
        let source = r#"
#pragma parameter glow "Glow" 0.5 0.0 1.0 0.1
varying vec2 vTexCoord;
uniform sampler2D s0;
uniform vec2 OutputSize;
void main(){ gl_FragColor = texture2D(s0, vTexCoord); }
"#;
        let param = ShaderParam {
            name: "glow".into(),
            label: "Glow".into(),
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.1,
            value: 0.5,
        };
        let (vertex, fragment, samplers) = build_sources(source, &[param]);
        assert!(vertex.contains("attribute vec2 aPosition"));
        assert!(vertex.contains("varying vec2 vTexCoord"));
        assert!(vertex.contains("uniform vec2 TextureSize"));
        assert_eq!(fragment.matches("uniform vec2 OutputSize;").count(), 1);
        assert_eq!(fragment.matches("uniform sampler2D s0;").count(), 1);
        assert!(fragment.contains("uniform float glow;"));
        assert!(fragment.contains("uniform float uBright;"));
        assert!(fragment.contains("uniform float FrameCount;"));
        assert!(fragment.contains("startSample(s0, vTexCoord)"));
        assert_eq!(samplers, vec!["s0".to_owned()]);
    }

    #[test]
    fn vertex_and_fragment_stages_are_split() {
        let source = r#"
#pragma stage vertex
attribute vec2 aPosition;
attribute vec2 aTexCoord;
varying vec2 vTexCoord;
void main(){ vTexCoord=aTexCoord; gl_Position=vec4(aPosition,0.0,1.0); }
#pragma stage fragment
precision mediump float;
varying vec2 vTexCoord;
uniform sampler2D s0;
void main(){ gl_FragColor=texture2D(s0,vTexCoord); }
"#;
        let (vertex, fragment, samplers) = build_sources(source, &[]);
        assert!(vertex.contains("gl_Position=vec4(aPosition"));
        assert!(!vertex.contains("gl_FragColor"));
        assert!(fragment.contains("gl_FragColor"));
        assert!(!fragment.contains("gl_Position"));
        assert_eq!(samplers, vec!["s0".to_owned()]);
    }

    #[test]
    fn retroarch_compatible_shaders_keep_their_stages_and_uniforms() {
        let source = r#"
#pragma parameter LEVEL "Level" 0.5 0.0 1.0 0.1
#if defined(VERTEX)
#if __VERSION__ >= 130
#define COMPAT_ATTRIBUTE in
#else
#define COMPAT_ATTRIBUTE attribute
#endif
COMPAT_ATTRIBUTE vec4 VertexCoord;
COMPAT_ATTRIBUTE vec2 TexCoord;
varying vec2 vTexCoord;
uniform mat4 MVPMatrix;
uniform int FrameCount;
void main(){ vTexCoord=TexCoord; gl_Position=MVPMatrix*VertexCoord; }
#elif defined(FRAGMENT)
precision mediump float;
uniform sampler2D Texture;
varying vec2 vTexCoord;
uniform int FrameCount;
#ifdef PARAMETER_UNIFORM
uniform float LEVEL;
#else
#define LEVEL 1.0
#endif
void main(){ gl_FragColor = COMPAT_TEXTURE(Texture, vTexCoord) * LEVEL; }
#endif
"#;
        let param = ShaderParam {
            name: "LEVEL".into(),
            label: "Level".into(),
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.1,
            value: 0.5,
        };
        let (vertex, fragment, samplers) = build_sources(source, &[param]);
        assert!(vertex.contains("COMPAT_ATTRIBUTE vec4 VertexCoord"));
        assert!(vertex.contains("gl_Position=MVPMatrix*VertexCoord"));
        assert!(!vertex.contains("gl_FragColor"));
        assert!(fragment.contains("gl_FragColor"));
        assert!(!fragment.contains("gl_Position"));
        assert!(!fragment.contains("#if defined(VERTEX)"));
        assert!(!fragment.contains("#elif defined(FRAGMENT)"));
        assert!(fragment.contains("startSample(Texture, vTexCoord)"));
        assert!(fragment.contains("#define PARAMETER_UNIFORM 1"));
        assert!(!fragment.contains("uniform float LEVEL;uniform float LEVEL;"));
        assert_eq!(fragment.matches("uniform float LEVEL;").count(), 1);
        assert!(is_int_uniform(source, "FrameCount"));
        assert_eq!(samplers, vec!["Texture".to_owned()]);
    }

    #[test]
    fn builtin_uniforms_include_nextui_contract() {
        let header = builtin_uniforms("", &[]);
        assert!(header.contains("uniform vec2 OrigTextureSize;"));
        assert!(header.contains("uniform vec2 OrigInputSize;"));
        assert!(header.contains("uniform int FrameDirection;"));
        assert!(header.contains("uniform vec2 OutputSize;"));
        assert!(header.contains("uniform vec2 TextureSize;"));
        assert!(header.contains("uniform vec2 InputSize;"));
    }

    #[test]
    fn final_pass_flips_y_in_its_vertex_shader() {
        let vs = std::str::from_utf8(FINAL_PASS_VS).unwrap();
        assert!(vs.contains("vec2(aTexCoord.x,1.0-aTexCoord.y)"));
        let fs = std::str::from_utf8(FINAL_PASS_FS).unwrap();
        assert!(fs.contains("uniform sampler2D uTex;"));
    }

    #[test]
    fn shader_pass_quad_uses_nextui_uv_domain() {
        // v=1 arriba, v=0 abajo: cada pase conserva el dominio de entrada.
        assert_eq!(
            shader_pass_verts(),
            [-1., -1., 0., 0., 1., -1., 1., 0., -1., 1., 0., 1., 1., 1., 1., 1.]
        );
    }

    #[test]
    fn final_quad_matches_game_quad_positions_with_inverted_uv() {
        let base = game_quad_verts(40.0, 0.0, 640.0, 480.0, 720, 480);
        let fin = final_quad_verts(40.0, 0.0, 640.0, 480.0, 720, 480);
        for i in [0usize, 1, 4, 5, 8, 9, 12, 13] {
            assert_eq!(fin[i], base[i], "posicion {i}");
        }
        for i in [3usize, 7, 11, 15] {
            assert_eq!(fin[i], 1.0 - base[i], "uv {i}");
        }
        // Panel completo: el vértice superior lleva v=1; tras el flip del
        // vertex shader final muestrea v=0 del FBO (fila superior del juego).
        let full = final_quad_verts(0.0, 0.0, 720.0, 480.0, 720, 480);
        assert_eq!(full[11], 1.0);
        assert_eq!(full[3], 0.0);
    }

    #[test]
    fn shader_chain_presents_through_final_pass_not_raw_viewport() {
        let source = include_str!("gpu.rs");
        // Salida real de cada pase, no siempre la final.
        assert!(source.contains("program.output_size,\n                        target_w as f32"));
        // Sin el antiguo viewport del último pase en origen invertido.
        assert!(!source.contains("(self.gl_viewport)(\n                            dst_x as GLint"));
        assert!(source.contains("final_quad_verts(dst_x, dst_y, dst_w, dst_h"));
        assert!(source.contains("OrigTextureSize"));
        assert!(source.contains("FrameDirection"));
    }

    #[test]
    fn round_calls_become_start_round_for_gles2() {
        // edge1pixel.glsl usa round() (ES 3.00); en GLES2 debe reescribirse.
        let source = r#"
uniform sampler2D s0;
varying vec2 vTexCoord;
void main(){ vec2 c = round(vTexCoord); float r = round(vTexCoord.x); gl_FragColor = texture2D(s0, c) + r; }
"#;
        let (_vertex, fragment, _samplers) = build_sources(source, &[]);
        assert!(fragment.contains("startRound(vTexCoord)"));
        assert!(fragment.contains("startRound(vTexCoord.x)"));
        assert!(fragment.contains("float startRound(float x){return floor(x+0.5);}"));
        assert!(fragment.contains("vec2 startRound(vec2 x){return floor(x+0.5);}"));
        assert!(fragment.contains("vec3 startRound(vec3 x){return floor(x+0.5);}"));
        assert!(fragment.contains("vec4 startRound(vec4 x){return floor(x+0.5);}"));
    }

    #[test]
    fn common_defines_reach_the_vertex_stage() {
        // scale3x.glsl: alias Cg comunes antes del guard de vertex.
        let source = r#"
#define float2 vec2
#define float4 vec4
#if defined(VERTEX)
attribute vec4 VertexCoord;
varying vec2 vTexCoord;
void main(){ float2 p = float2(VertexCoord.xy); vTexCoord = p; gl_Position = VertexCoord; }
#elif defined(FRAGMENT)
precision mediump float;
uniform sampler2D Texture;
varying vec2 vTexCoord;
void main(){ gl_FragColor = texture2D(Texture, vTexCoord); }
#endif
"#;
        let (vertex, fragment, _samplers) = build_sources(source, &[]);
        assert!(vertex.contains("#define float2 vec2"));
        assert!(vertex.contains("#define float4 vec4"));
        assert!(fragment.contains("#define float2 vec2"));
    }

    #[test]
    fn shader_sources_keep_directives_on_their_own_lines() {
        // Regresión real (start-ui.log): scale3x y res-independent-scanlines
        // fallaban en el vertex con "Typename expected, found '#'" porque la
        // cabecera de uniforms sin '\n' final pegaba el primer `#define`
        // común a la última declaración en la misma línea.
        for (name, source) in [
            (
                "scale3x",
                include_str!("../../../dist/sdcard/Shaders/glsl/scale3x.glsl"),
            ),
            (
                "res-independent-scanlines",
                include_str!("../../../dist/sdcard/Shaders/glsl/res-independent-scanlines.glsl"),
            ),
        ] {
            let (vertex, fragment, _samplers) = build_sources(source, &[]);
            for (stage, text) in [("vertex", &vertex), ("fragment", &fragment)] {
                assert!(
                    !text.contains(";#define") && !text.contains(";#pragma"),
                    "{name}/{stage}: directiva pegada a la línea anterior"
                );
                assert!(
                    text.lines().all(|line| {
                        let trimmed = line.trim_start();
                        trimmed.is_empty() || !trimmed.starts_with('#') || line.starts_with('#')
                    }),
                    "{name}/{stage}: '#' solo como directiva al inicio de línea"
                );
            }
        }
        let (vertex, _fragment, _samplers) = build_sources(
            include_str!("../../../dist/sdcard/Shaders/glsl/scale3x.glsl"),
            &[],
        );
        assert!(
            vertex
                .lines()
                .any(|line| line.trim_start().starts_with("#define float2 ")),
            "los alias Cg comunes siguen llegando al vertex en su propia línea"
        );
    }

    #[test]
    fn info_log_string_stops_at_nul_and_trims() {
        assert_eq!(info_log_string(b"  error: syntax\0basura"), "error: syntax");
        assert_eq!(info_log_string(b""), "");
        assert_eq!(info_log_string(b"sin nul"), "sin nul");
    }

    #[test]
    fn compile_errors_carry_path_and_info_log() {
        let source = include_str!("gpu.rs");
        assert!(source.contains("glGetShaderInfoLog"));
        assert!(source.contains("glGetProgramInfoLog"));
        assert!(source.contains("shader compile failed: {log}"));
        assert!(source.contains("program link failed: {log}"));
        // La ruta del pase de usuario es la etiqueta del error.
        assert!(source.contains("&pass.path"));
    }
}
