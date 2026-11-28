//! Renderizado GPU (EGL + GLES2) para el frame del core en H700.
//! Usa libloading para evitar dependencia C directa. Fallback: fbdev CPU.

use std::ffi::{c_char, c_void};
use std::ptr;

use libloading::Library;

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
const GL_FRAGMENT_SHADER: GLenum = 0x8B30;
const GL_COMPILE_STATUS: GLenum = 0x8B81;
const GL_LINK_STATUS: GLenum = 0x8B82;
const GL_ARRAY_BUFFER: GLenum = 0x8892;
const GL_STATIC_DRAW: GLenum = 0x88E4;

#[repr(C)]
struct FbdevWindow { width: u16, height: u16 }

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
    prog: GLuint,
    a_pos: GLint,
    a_uv: GLint,
    u_tex: GLint,
    u_bright: GLint,
    u_phosphor: GLint,
    u_temp: GLint,
    /// -1.0 = warm, 0.0 = neutral, 1.0 = cool.
    temp: f32,
    vbo: GLuint,
    // EGL
    egl_get_display: unsafe extern "C" fn(Ptr) -> Ptr,
    egl_initialize: unsafe extern "C" fn(Ptr, *mut EGLint, *mut EGLint) -> EGLBoolean,
    egl_bind_api: unsafe extern "C" fn(EGLuint) -> EGLBoolean,
    egl_choose_config: unsafe extern "C" fn(Ptr, *const EGLint, *mut Ptr, EGLint, *mut EGLint) -> EGLBoolean,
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
    gl_tex_image_2d: unsafe extern "C" fn(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, *const c_void),
    gl_tex_sub_image_2d: unsafe extern "C" fn(GLenum, GLint, GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, *const c_void),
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
    gl_vertex_attrib_pointer: unsafe extern "C" fn(GLuint, GLint, GLenum, u8, GLsizei, *const c_void),
    gl_uniform1i: unsafe extern "C" fn(GLint, GLint),
    gl_uniform1f: unsafe extern "C" fn(GLint, GLfloat),
    gl_active_texture: unsafe extern "C" fn(GLenum),
    gl_draw_arrays: unsafe extern "C" fn(GLenum, GLint, GLsizei),
    gl_delete_textures: unsafe extern "C" fn(GLsizei, *const GLuint),
    gl_delete_buffers: unsafe extern "C" fn(GLsizei, *const GLuint),
    gl_pixel_storei: unsafe extern "C" fn(GLenum, GLint),
    gl_finish: Option<unsafe extern "C" fn()>,
}

unsafe fn sym<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    lib.get::<T>(name).map(|s| *s).map_err(|e| format!("{}: {e}", String::from_utf8_lossy(name)))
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
            let egl_initialize: unsafe extern "C" fn(Ptr, *mut EGLint, *mut EGLint) -> EGLBoolean = sym(&egl, b"eglInitialize\0")?;
            let egl_bind_api: unsafe extern "C" fn(EGLuint) -> EGLBoolean = sym(&egl, b"eglBindAPI\0")?;
            let egl_choose_config: unsafe extern "C" fn(Ptr, *const EGLint, *mut Ptr, EGLint, *mut EGLint) -> EGLBoolean = sym(&egl, b"eglChooseConfig\0")?;
            let egl_create_window_surface: unsafe extern "C" fn(Ptr, Ptr, Ptr, *const EGLint) -> Ptr = sym(&egl, b"eglCreateWindowSurface\0")?;
            let egl_create_context: unsafe extern "C" fn(Ptr, Ptr, Ptr, *const EGLint) -> Ptr = sym(&egl, b"eglCreateContext\0")?;
            let egl_make_current: unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr) -> EGLBoolean = sym(&egl, b"eglMakeCurrent\0")?;
            let egl_swap_buffers: unsafe extern "C" fn(Ptr, Ptr) -> EGLBoolean = sym(&egl, b"eglSwapBuffers\0")?;
            let egl_swap_interval: unsafe extern "C" fn(Ptr, EGLint) -> EGLBoolean = sym(&egl, b"eglSwapInterval\0")?;
            let egl_query_surface: unsafe extern "C" fn(Ptr, Ptr, EGLint, *mut EGLint) -> EGLBoolean = sym(&egl, b"eglQuerySurface\0")?;
            let egl_terminate: unsafe extern "C" fn(Ptr) -> EGLBoolean = sym(&egl, b"eglTerminate\0")?;

            let display = egl_get_display(EGL_DEFAULT_DISPLAY);
            if display == EGL_NO_DISPLAY { return Err("eglGetDisplay returned EGL_NO_DISPLAY".into()); }
            if egl_initialize(display, ptr::null_mut(), ptr::null_mut()) == EGL_FALSE { return Err("eglInitialize failed".into()); }
            egl_bind_api(EGL_OPENGL_ES_API);
            let attrs = [EGL_SURFACE_TYPE,EGL_WINDOW_BIT,EGL_RED_SIZE,8,EGL_GREEN_SIZE,8,EGL_BLUE_SIZE,8,EGL_ALPHA_SIZE,0,EGL_RENDERABLE_TYPE,EGL_OPENGL_ES2_BIT,EGL_NONE];
            let mut cfg: Ptr = ptr::null_mut();
            let mut n = 0;
            if egl_choose_config(display, attrs.as_ptr(), &mut cfg, 1, &mut n) == EGL_FALSE || n == 0 {
                return Err("eglChooseConfig failed or no config".into());
            }
            let mut win = Box::new(FbdevWindow { width: 720, height: 480 });
            let native = &mut *win as *mut FbdevWindow as Ptr;
            let mut surface = egl_create_window_surface(display, cfg, native, ptr::null());
            if surface == EGL_NO_SURFACE {
                eprintln!("start-player: gpu: eglCreateWindowSurface with native failed, retrying null");
                surface = egl_create_window_surface(display, cfg, ptr::null_mut(), ptr::null());
            }
            if surface == EGL_NO_SURFACE { return Err("eglCreateWindowSurface failed (native and null)".into()); }
            let ctx_attrs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
            let context = egl_create_context(display, cfg, EGL_NO_CONTEXT, ctx_attrs.as_ptr());
            if context == EGL_NO_CONTEXT { return Err("eglCreateContext failed".into()); }
            if egl_make_current(display, surface, surface, context) == EGL_FALSE { return Err("eglMakeCurrent failed".into()); }
            egl_swap_interval(display, 1);
            let (mut w, mut h) = (720i32, 480i32);
            egl_query_surface(display, surface, EGL_WIDTH, &mut w);
            egl_query_surface(display, surface, EGL_HEIGHT, &mut h);
            if w <= 0 { w = 720; }
            if h <= 0 { h = 480; }
            win.width = w as u16; win.height = h as u16;

            macro_rules! gs { ($n:literal) => { sym::<_>(&gles, $n)? }; }
            let gl_viewport: unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei) = gs!(b"glViewport\0");
            let gl_clear_color: unsafe extern "C" fn(GLfloat, GLfloat, GLfloat, GLfloat) = gs!(b"glClearColor\0");
            let gl_clear: unsafe extern "C" fn(GLenum) = gs!(b"glClear\0");
            let gl_gen_textures: unsafe extern "C" fn(GLsizei, *mut GLuint) = gs!(b"glGenTextures\0");
            let gl_bind_texture: unsafe extern "C" fn(GLenum, GLuint) = gs!(b"glBindTexture\0");
            let gl_tex_parameteri: unsafe extern "C" fn(GLenum, GLenum, GLint) = gs!(b"glTexParameteri\0");
            let gl_tex_image_2d: unsafe extern "C" fn(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, *const c_void) = gs!(b"glTexImage2D\0");
            let gl_tex_sub_image_2d: unsafe extern "C" fn(GLenum, GLint, GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, *const c_void) = gs!(b"glTexSubImage2D\0");
            let gl_create_shader: unsafe extern "C" fn(GLenum) -> GLuint = gs!(b"glCreateShader\0");
            let gl_shader_source: unsafe extern "C" fn(GLuint, GLsizei, *const *const c_char, *const GLint) = gs!(b"glShaderSource\0");
            let gl_compile_shader: unsafe extern "C" fn(GLuint) = gs!(b"glCompileShader\0");
            let gl_get_shaderiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint) = gs!(b"glGetShaderiv\0");
            let gl_create_program: unsafe extern "C" fn() -> GLuint = gs!(b"glCreateProgram\0");
            let gl_attach_shader: unsafe extern "C" fn(GLuint, GLuint) = gs!(b"glAttachShader\0");
            let gl_link_program: unsafe extern "C" fn(GLuint) = gs!(b"glLinkProgram\0");
            let gl_get_programiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint) = gs!(b"glGetProgramiv\0");
            let gl_use_program: unsafe extern "C" fn(GLuint) = gs!(b"glUseProgram\0");
            let gl_get_attrib_location: unsafe extern "C" fn(GLuint, *const c_char) -> GLint = gs!(b"glGetAttribLocation\0");
            let gl_get_uniform_location: unsafe extern "C" fn(GLuint, *const c_char) -> GLint = gs!(b"glGetUniformLocation\0");
            let gl_gen_buffers: unsafe extern "C" fn(GLsizei, *mut GLuint) = gs!(b"glGenBuffers\0");
            let gl_bind_buffer: unsafe extern "C" fn(GLenum, GLuint) = gs!(b"glBindBuffer\0");
            let gl_buffer_data: unsafe extern "C" fn(GLenum, isize, *const c_void, GLenum) = gs!(b"glBufferData\0");
            let gl_enable_vertex_attrib_array: unsafe extern "C" fn(GLuint) = gs!(b"glEnableVertexAttribArray\0");
            let gl_vertex_attrib_pointer: unsafe extern "C" fn(GLuint, GLint, GLenum, u8, GLsizei, *const c_void) = gs!(b"glVertexAttribPointer\0");
            let gl_uniform1i: unsafe extern "C" fn(GLint, GLint) = gs!(b"glUniform1i\0");
            let gl_uniform1f: unsafe extern "C" fn(GLint, GLfloat) = gs!(b"glUniform1f\0");
            let gl_active_texture: unsafe extern "C" fn(GLenum) = gs!(b"glActiveTexture\0");
            let gl_draw_arrays: unsafe extern "C" fn(GLenum, GLint, GLsizei) = gs!(b"glDrawArrays\0");
            let gl_delete_textures: unsafe extern "C" fn(GLsizei, *const GLuint) = gs!(b"glDeleteTextures\0");
            let gl_delete_buffers: unsafe extern "C" fn(GLsizei, *const GLuint) = gs!(b"glDeleteBuffers\0");
            let gl_pixel_storei: unsafe extern "C" fn(GLenum, GLint) = gs!(b"glPixelStorei\0");
            let gl_finish: Option<unsafe extern "C" fn()> = sym::<unsafe extern "C" fn()>(&gles, b"glFinish\0").ok();

            gl_viewport(0, 0, w, h);
            gl_clear_color(0.0, 0.0, 0.0, 1.0);
            gl_clear(GL_COLOR_BUFFER_BIT);
            egl_swap_buffers(display, surface);
            gl_clear(GL_COLOR_BUFFER_BIT);
            egl_swap_buffers(display, surface);
            let mut tex = 0u32;
            gl_gen_textures(1, &mut tex);
            gl_bind_texture(GL_TEXTURE_2D, tex);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            gl_pixel_storei(0x0CF5 /*UNPACK_ALIGNMENT*/, 1);
            let zero_tex = [0u32; 4];
            gl_tex_image_2d(GL_TEXTURE_2D, 0, GL_RGBA as GLint, 2, 2, 0, GL_RGBA, GL_UNSIGNED_BYTE, zero_tex.as_ptr().cast());

            let vs_src = b"attribute vec2 aPos;attribute vec2 aUv;varying vec2 vUv;void main(){gl_Position=vec4(aPos,0.0,1.0);vUv=aUv;}\0";
            let fs_src = b"precision mediump float;varying vec2 vUv;uniform sampler2D uTex;uniform float uBright;uniform float uPhosphor;uniform float uTemp;void main(){vec4 c=texture2D(uTex,vUv);vec3 rgb=vec3(c.b,c.g,c.r);rgb=mix(rgb,vec3(1.0),clamp(uPhosphor,0.0,1.0))*uBright;float warm=max(-uTemp,0.0);float cool=max(uTemp,0.0);rgb.r*=1.0+0.18*warm-0.12*cool;rgb.g*=1.0-0.05*abs(uTemp);rgb.b*=1.0-0.18*warm+0.15*cool;gl_FragColor=vec4(clamp(rgb,0.0,1.0),c.a);}\0";
            let prog = make_prog(gl_create_shader, gl_shader_source, gl_compile_shader, gl_get_shaderiv, gl_create_program, gl_attach_shader, gl_link_program, gl_get_programiv, vs_src, fs_src)?;
            gl_use_program(prog);
            let a_pos_name = b"aPos\0"; let a_uv_name = b"aUv\0"; let u_tex_name = b"uTex\0"; let u_bright_name = b"uBright\0"; let u_phosphor_name = b"uPhosphor\0"; let u_temp_name = b"uTemp\0";
            let a_pos = gl_get_attrib_location(prog, a_pos_name.as_ptr().cast());
            let a_uv = gl_get_attrib_location(prog, a_uv_name.as_ptr().cast());
            let u_tex = gl_get_uniform_location(prog, u_tex_name.as_ptr().cast());
            let u_bright = gl_get_uniform_location(prog, u_bright_name.as_ptr().cast());
            let u_phosphor = gl_get_uniform_location(prog, u_phosphor_name.as_ptr().cast());
            let u_temp = gl_get_uniform_location(prog, u_temp_name.as_ptr().cast());
            let mut vbo = 0u32;
            gl_gen_buffers(1, &mut vbo);
            gl_bind_buffer(GL_ARRAY_BUFFER, vbo);
            // x,y,u,v for triangle strip covering full screen, updated per frame
            let verts: [f32; 16] = [-1.,-1.,0.,1., 1.,-1.,1.,1., -1.,1.,0.,0., 1.,1.,1.,0.];
            gl_buffer_data(GL_ARRAY_BUFFER, (verts.len()*4) as isize, verts.as_ptr().cast(), GL_STATIC_DRAW);
            gl_enable_vertex_attrib_array(a_pos as GLuint);
            gl_vertex_attrib_pointer(a_pos as GLuint, 2, GL_FLOAT, GL_FALSE, 16, ptr::null());
            gl_enable_vertex_attrib_array(a_uv as GLuint);
            gl_vertex_attrib_pointer(a_uv as GLuint, 2, GL_FLOAT, GL_FALSE, 16, 8usize as *const c_void);
            gl_uniform1i(u_tex, 0);
            gl_uniform1f(u_bright, 1.0);
            gl_uniform1f(u_phosphor, 0.0);
            gl_uniform1f(u_temp, 0.0);
            gl_active_texture(GL_TEXTURE0);
            gl_bind_texture(GL_TEXTURE_2D, tex);
            gl_pixel_storei(0x0CF5 /*UNPACK_ALIGNMENT*/, 1);

            eprintln!("start-player: GPU EGL OK {}x{}", w, h);
            Ok(Gpu {
                _egl: egl, _gles: gles, display, surface, context, win, w: w as u32, h: h as u32,
                tex, tex_w: 0, tex_h: 0, prog, a_pos, a_uv, u_tex, u_bright, u_phosphor, u_temp, temp: 0.0, vbo,
                egl_get_display, egl_initialize, egl_bind_api, egl_choose_config, egl_create_window_surface, egl_create_context, egl_make_current, egl_swap_buffers, egl_swap_interval, egl_query_surface, egl_terminate,
                gl_viewport, gl_clear_color, gl_clear, gl_gen_textures, gl_bind_texture, gl_tex_parameteri, gl_tex_image_2d, gl_tex_sub_image_2d, gl_create_shader, gl_shader_source, gl_compile_shader, gl_get_shaderiv, gl_create_program, gl_attach_shader, gl_link_program, gl_get_programiv, gl_use_program, gl_get_attrib_location, gl_get_uniform_location, gl_gen_buffers, gl_bind_buffer, gl_buffer_data, gl_enable_vertex_attrib_array, gl_vertex_attrib_pointer, gl_uniform1i, gl_uniform1f, gl_active_texture, gl_draw_arrays, gl_delete_textures, gl_delete_buffers, gl_pixel_storei, gl_finish,
            })
        }
    }

    /// 0..=100 soft colour grade; 50 is neutral. Mirrors the UI framebuffer tint.
    pub fn set_color_temperature(&mut self, percent: u8) {
        self.temp = (percent.min(100) as f32 - 50.0) / 50.0;
    }

    pub fn present(&mut self, src: &[u32], sw: u32, sh: u32, aspect: f32) {
        let (x0, y0, rw, rh) = fit_rect(aspect, self.w, self.h);
        self.present_scaled(src, sw, sh, x0, y0, rw, rh);
    }

    /// Presenta textura con rectángulo destino explícito (coords píxel panel).
    /// Usado por transiciones CRT (ancho fijo, altura animada) en GPU.
    #[allow(clippy::too_many_arguments)]
    pub fn present_scaled(&mut self, src: &[u32], sw: u32, sh: u32, dst_x: f32, dst_y: f32, dst_w: f32, dst_h: f32) {
        self.present_scaled_bright(src, sw, sh, dst_x, dst_y, dst_w, dst_h, 1.0);
    }

    /// Presenta con rectángulo destino y brillo uniforme (shader uBright).
    /// `brightness=1.0` normal; >1.0 realce sutil para transición CRT.
    #[allow(clippy::too_many_arguments)]
    pub fn present_scaled_bright(&mut self, src: &[u32], sw: u32, sh: u32, dst_x: f32, dst_y: f32, dst_w: f32, dst_h: f32, brightness: f32) {
        self.present_scaled_bright_phosphor(src, sw, sh, dst_x, dst_y, dst_w, dst_h, brightness, 0.0);
    }

    /// Presenta con brillo y fósforo CRT (uPhosphor 0..1 mezcla a blanco).
    #[allow(clippy::too_many_arguments)]
    pub fn present_scaled_bright_phosphor(&mut self, src: &[u32], sw: u32, sh: u32, dst_x: f32, dst_y: f32, dst_w: f32, dst_h: f32, brightness: f32, phosphor: f32) {
        if sw == 0 || sh == 0 || src.len() < sw as usize * sh as usize { return; }
        unsafe {
            (self.gl_clear_color)(0.0, 0.0, 0.0, 1.0);
            (self.gl_clear)(GL_COLOR_BUFFER_BIT);
            (self.gl_bind_texture)(GL_TEXTURE_2D, self.tex);
            if self.tex_w != sw || self.tex_h != sh {
                (self.gl_tex_image_2d)(GL_TEXTURE_2D, 0, GL_RGBA as GLint, sw as GLsizei, sh as GLsizei, 0, GL_RGBA, GL_UNSIGNED_BYTE, src.as_ptr().cast());
                self.tex_w = sw; self.tex_h = sh;
            } else {
                (self.gl_tex_sub_image_2d)(GL_TEXTURE_2D, 0, 0, 0, sw as GLsizei, sh as GLsizei, GL_RGBA, GL_UNSIGNED_BYTE, src.as_ptr().cast());
            }
            (self.gl_uniform1f)(self.u_bright, brightness);
            (self.gl_uniform1f)(self.u_phosphor, phosphor);
            (self.gl_uniform1f)(self.u_temp, self.temp);
            let fw = self.w as f32;
            let fh = self.h as f32;
            let l = (dst_x / fw) * 2.0 - 1.0;
            let r = ((dst_x + dst_w) / fw) * 2.0 - 1.0;
            let t = 1.0 - (dst_y / fh) * 2.0;
            let b = 1.0 - ((dst_y + dst_h) / fh) * 2.0;
            let verts: [f32; 16] = [l,b,0.,1., r,b,1.,1., l,t,0.,0., r,t,1.,0.];
            (self.gl_bind_buffer)(GL_ARRAY_BUFFER, self.vbo);
            (self.gl_buffer_data)(GL_ARRAY_BUFFER, (verts.len()*4) as isize, verts.as_ptr().cast(), GL_STATIC_DRAW);
            (self.gl_vertex_attrib_pointer)(self.a_pos as GLuint, 2, GL_FLOAT, GL_FALSE, 16, ptr::null());
            (self.gl_vertex_attrib_pointer)(self.a_uv as GLuint, 2, GL_FLOAT, GL_FALSE, 16, 8usize as *const c_void);
            (self.gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            (self.gl_uniform1f)(self.u_bright, 1.0);
            (self.gl_uniform1f)(self.u_phosphor, 0.0);
            if let Some(gl_finish) = self.gl_finish {
                gl_finish();
            }
            (self.egl_swap_buffers)(self.display, self.surface);
        }
    }

    pub fn close(&mut self) {
        unsafe {
            (self.gl_delete_textures)(1, &self.tex);
            (self.gl_delete_buffers)(1, &self.vbo);
            (self.egl_make_current)(self.display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            (self.egl_terminate)(self.display);
        }
        self.display = EGL_NO_DISPLAY;
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        if self.display != EGL_NO_DISPLAY { self.close(); }
    }
}

fn fit_rect(aspect: f32, out_w: u32, out_h: u32) -> (f32, f32, f32, f32) {
    let aspect = if aspect.is_finite() && aspect > 0.0 { aspect } else { 4.0 / 3.0 };
    let mut w = (out_h as f32 * aspect).round().max(1.0);
    let mut h = out_h as f32;
    if w > out_w as f32 { w = out_w as f32; h = (w / aspect).round().max(1.0); }
    let x = ((out_w as f32 - w) * 0.5).round();
    let y = ((out_h as f32 - h) * 0.5).round();
    (x, y, w, h)
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_prog(
    create_shader: unsafe extern "C" fn(GLenum) -> GLuint,
    shader_source: unsafe extern "C" fn(GLuint, GLsizei, *const *const c_char, *const GLint),
    compile_shader: unsafe extern "C" fn(GLuint),
    get_shaderiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    create_program: unsafe extern "C" fn() -> GLuint,
    attach_shader: unsafe extern "C" fn(GLuint, GLuint),
    link_program: unsafe extern "C" fn(GLuint),
    get_programiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    vs: &[u8], fs: &[u8],
) -> Result<GLuint, String> {
    unsafe fn comp(create_shader: unsafe extern "C" fn(GLenum)->GLuint, shader_source: unsafe extern "C" fn(GLuint,GLsizei,*const *const c_char,*const GLint), compile_shader: unsafe extern "C" fn(GLuint), get_shaderiv: unsafe extern "C" fn(GLuint,GLenum,*mut GLint), kind: GLenum, src: &[u8]) -> Result<GLuint, String> {
        let s = create_shader(kind);
        let p = src.as_ptr().cast();
        shader_source(s, 1, &p, ptr::null());
        compile_shader(s);
        let mut ok = 0; get_shaderiv(s, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 { return Err("shader compile".into()); }
        Ok(s)
    }
    let vs = comp(create_shader, shader_source, compile_shader, get_shaderiv, GL_VERTEX_SHADER, vs)?;
    let fs = comp(create_shader, shader_source, compile_shader, get_shaderiv, GL_FRAGMENT_SHADER, fs)?;
    let p = create_program();
    attach_shader(p, vs); attach_shader(p, fs); link_program(p);
    let mut ok = 0; get_programiv(p, GL_LINK_STATUS, &mut ok);
    if ok == 0 { return Err("program link".into()); }
    Ok(p)
}
