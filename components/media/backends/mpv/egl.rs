/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Hand-written bindings to the subset of `EGL/egl.h` used here, checked against the
//! headers of EGL 1.5 (Khronos, Apache 2.0). Linking is set up by `build.rs`.

use std::ffi::{CStr, c_void};
use std::{fmt, ptr};

mod ffi {
    use std::ffi::{c_char, c_uint, c_void};

    pub type EGLBoolean = c_uint;
    pub type EGLenum = c_uint;
    pub type EGLint = i32;
    pub type EGLDisplay = *mut c_void;
    pub type EGLConfig = *mut c_void;
    pub type EGLContext = *mut c_void;
    pub type EGLSurface = *mut c_void;

    pub const EGL_FALSE: EGLBoolean = 0;
    pub const EGL_SUCCESS: EGLint = 0x3000;
    pub const EGL_NONE: EGLint = 0x3038;
    pub const EGL_CONFIG_ID: EGLint = 0x3028;
    pub const EGL_CONTEXT_CLIENT_TYPE: EGLint = 0x3097;
    pub const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;
    pub const EGL_OPENGL_ES_API: EGLenum = 0x30A0;

    #[link(name = "EGL")]
    unsafe extern "C" {
        pub fn eglGetError() -> EGLint;
        pub fn eglGetProcAddress(procname: *const c_char) -> *mut c_void;
        pub fn eglBindAPI(api: EGLenum) -> EGLBoolean;
        pub fn eglQueryContext(
            dpy: EGLDisplay,
            ctx: EGLContext,
            attribute: EGLint,
            value: *mut EGLint,
        ) -> EGLBoolean;
        pub fn eglChooseConfig(
            dpy: EGLDisplay,
            attrib_list: *const EGLint,
            configs: *mut EGLConfig,
            config_size: EGLint,
            num_config: *mut EGLint,
        ) -> EGLBoolean;
        pub fn eglCreateContext(
            dpy: EGLDisplay,
            config: EGLConfig,
            share_context: EGLContext,
            attrib_list: *const EGLint,
        ) -> EGLContext;
        pub fn eglMakeCurrent(
            dpy: EGLDisplay,
            draw: EGLSurface,
            read: EGLSurface,
            ctx: EGLContext,
        ) -> EGLBoolean;
        pub fn eglGetCurrentContext() -> EGLContext;
        pub fn eglDestroyContext(dpy: EGLDisplay, ctx: EGLContext) -> EGLBoolean;
    }
}

#[derive(Debug)]
pub struct EglError {
    call: &'static str,
    code: ffi::EGLint,
}

impl fmt::Display for EglError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed: EGL error {:#x}", self.call, self.code)
    }
}

impl std::error::Error for EglError {}

fn check(succeeded: bool, call: &'static str) -> Result<(), EglError> {
    if succeeded {
        return Ok(());
    }
    let code = unsafe { ffi::eglGetError() };
    Err(EglError {
        call,
        code: if code == ffi::EGL_SUCCESS {
            ffi::EGL_NONE
        } else {
            code
        },
    })
}

pub struct SharedContext {
    display: ffi::EGLDisplay,
    context: ffi::EGLContext,
    api: ffi::EGLenum,
}

// EGL contexts may be used from any thread, as long as they are current on one at a time,
// which `make_current` taking `&mut self` ensures.
unsafe impl Send for SharedContext {}

impl SharedContext {
    /// # Safety
    /// `display` must be an initialized `EGLDisplay` and `share` an `EGLContext` of it, both
    /// alive for as long as the new context.
    pub unsafe fn new(display: *mut c_void, share: *mut c_void) -> Result<SharedContext, EglError> {
        let query = |attribute| {
            let mut value = 0;
            check(
                unsafe { ffi::eglQueryContext(display, share, attribute, &mut value) } !=
                    ffi::EGL_FALSE,
                "eglQueryContext",
            )
            .map(|()| value)
        };
        let config_id = query(ffi::EGL_CONFIG_ID)?;
        let api = query(ffi::EGL_CONTEXT_CLIENT_TYPE)? as ffi::EGLenum;
        let version = query(ffi::EGL_CONTEXT_CLIENT_VERSION)?;

        // A context made without a config (EGL_KHR_no_config_context) has the ID 0.
        let mut config = ptr::null_mut();
        if config_id != 0 {
            let attributes = [ffi::EGL_CONFIG_ID, config_id, ffi::EGL_NONE];
            let mut found = 0;
            check(
                unsafe {
                    ffi::eglChooseConfig(display, attributes.as_ptr(), &mut config, 1, &mut found)
                } != ffi::EGL_FALSE &&
                    found == 1,
                "eglChooseConfig",
            )?;
        }

        check(
            unsafe { ffi::eglBindAPI(api) } != ffi::EGL_FALSE,
            "eglBindAPI",
        )?;
        let attributes = if api == ffi::EGL_OPENGL_ES_API {
            vec![ffi::EGL_CONTEXT_CLIENT_VERSION, version, ffi::EGL_NONE]
        } else {
            vec![ffi::EGL_NONE]
        };
        let context = unsafe { ffi::eglCreateContext(display, config, share, attributes.as_ptr()) };
        check(!context.is_null(), "eglCreateContext")?;
        Ok(SharedContext {
            display,
            context,
            api,
        })
    }

    pub fn make_current(&mut self) -> Result<(), EglError> {
        check(
            unsafe { ffi::eglBindAPI(self.api) } != ffi::EGL_FALSE,
            "eglBindAPI",
        )?;
        check(
            unsafe {
                ffi::eglMakeCurrent(self.display, ptr::null_mut(), ptr::null_mut(), self.context)
            } != ffi::EGL_FALSE,
            "eglMakeCurrent",
        )
    }

    /// Core functions too: EGL 1.5 and EGL_KHR_get_all_proc_addresses.
    pub fn get_proc_address(name: &CStr) -> *mut c_void {
        unsafe { ffi::eglGetProcAddress(name.as_ptr()) }
    }
}

impl Drop for SharedContext {
    fn drop(&mut self) {
        unsafe {
            if ffi::eglGetCurrentContext() == self.context {
                ffi::eglMakeCurrent(
                    self.display,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
            }
            ffi::eglDestroyContext(self.display, self.context);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_uint;
    use std::sync::Arc;
    use std::{mem, thread};

    use super::*;
    use crate::handle::{MpvHandle, RenderContext};

    const EGL_PLATFORM_SURFACELESS_MESA: ffi::EGLenum = 0x31DD;
    const EGL_OPENGL_API: ffi::EGLenum = 0x30A2;
    const EGL_CONTEXT_MAJOR_VERSION: ffi::EGLint = 0x3098;
    const EGL_CONTEXT_MINOR_VERSION: ffi::EGLint = 0x30FB;
    const EGL_CONTEXT_OPENGL_PROFILE_MASK: ffi::EGLint = 0x30FD;
    const EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT: ffi::EGLint = 1;
    const GL_TEXTURE_2D: c_uint = 0x0DE1;
    const GL_TRUE: u8 = 1;

    #[link(name = "EGL")]
    unsafe extern "C" {
        fn eglGetPlatformDisplay(
            platform: ffi::EGLenum,
            native_display: *mut c_void,
            attrib_list: *const isize,
        ) -> ffi::EGLDisplay;
        fn eglInitialize(
            dpy: ffi::EGLDisplay,
            major: *mut ffi::EGLint,
            minor: *mut ffi::EGLint,
        ) -> ffi::EGLBoolean;
    }

    fn display() -> Option<ffi::EGLDisplay> {
        let display = unsafe {
            eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, ptr::null_mut(), ptr::null())
        };
        let initialized = !display.is_null() &&
            unsafe { eglInitialize(display, ptr::null_mut(), ptr::null_mut()) } !=
                ffi::EGL_FALSE;
        if !initialized {
            println!("Skipped: no surfaceless EGL display");
        }
        initialized.then_some(display)
    }

    /// The versions Servo asks for, in `rendering_context.rs`.
    fn servo_context(display: ffi::EGLDisplay, api: ffi::EGLenum) -> ffi::EGLContext {
        let attributes = if api == ffi::EGL_OPENGL_ES_API {
            vec![EGL_CONTEXT_MAJOR_VERSION, 3, ffi::EGL_NONE]
        } else {
            vec![
                EGL_CONTEXT_MAJOR_VERSION,
                3,
                EGL_CONTEXT_MINOR_VERSION,
                2,
                EGL_CONTEXT_OPENGL_PROFILE_MASK,
                EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT,
                ffi::EGL_NONE,
            ]
        };
        unsafe {
            assert_ne!(ffi::eglBindAPI(api), ffi::EGL_FALSE);
            let context = ffi::eglCreateContext(
                display,
                ptr::null_mut(),
                ptr::null_mut(),
                attributes.as_ptr(),
            );
            assert!(!context.is_null(), "EGL error {:#x}", ffi::eglGetError());
            context
        }
    }

    fn make_current(display: ffi::EGLDisplay, context: ffi::EGLContext) {
        let made =
            unsafe { ffi::eglMakeCurrent(display, ptr::null_mut(), ptr::null_mut(), context) };
        assert_ne!(made, ffi::EGL_FALSE);
    }

    /// # Safety
    /// `F` must be the type of the OpenGL function `name`.
    unsafe fn gl<F: Copy>(name: &CStr) -> F {
        let function = SharedContext::get_proc_address(name);
        assert!(!function.is_null(), "{name:?} not found");
        unsafe { mem::transmute_copy(&function) }
    }

    #[test]
    fn shared_contexts_see_the_textures_of_servo() {
        let Some(display) = display() else {
            return;
        };
        for api in [EGL_OPENGL_API, ffi::EGL_OPENGL_ES_API] {
            shared_context_sees_the_textures_of(display, api);
        }
    }

    fn shared_context_sees_the_textures_of(display: ffi::EGLDisplay, api: ffi::EGLenum) {
        let servo = servo_context(display, api);
        make_current(display, servo);
        let gen_textures: extern "C" fn(i32, *mut c_uint) = unsafe { gl(c"glGenTextures") };
        let bind_texture: extern "C" fn(c_uint, c_uint) = unsafe { gl(c"glBindTexture") };
        let is_texture: extern "C" fn(c_uint) -> u8 = unsafe { gl(c"glIsTexture") };
        let mut texture = 0;
        gen_textures(1, &mut texture);
        // The texture object only exists once bound.
        bind_texture(GL_TEXTURE_2D, texture);
        make_current(display, ptr::null_mut());

        let mut shared = unsafe { SharedContext::new(display, servo) }.unwrap();
        let seen = thread::spawn(move || {
            shared.make_current().unwrap();
            is_texture(texture)
        })
        .join()
        .unwrap();
        assert_eq!(seen, GL_TRUE);

        let unshared = servo_context(display, api);
        make_current(display, unshared);
        assert_ne!(is_texture(texture), GL_TRUE);
        make_current(display, ptr::null_mut());
    }

    #[test]
    #[cfg(has_libmpv)]
    fn mpv_renders_with_a_shared_context() {
        let Some(display) = display() else {
            return;
        };
        let servo = servo_context(display, EGL_OPENGL_API);
        let mut shared = unsafe { SharedContext::new(display, servo) }.unwrap();
        shared.make_current().unwrap();
        let handle = Arc::new(MpvHandle::new(&[("ao", "null"), ("vo", "libmpv")]).unwrap());
        let render =
            RenderContext::new_opengl(handle, SharedContext::get_proc_address, || {}).unwrap();
        drop(render);
    }
}
