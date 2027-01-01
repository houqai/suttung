//! opengl32, which cannot make a context: there is no OpenGL here.
//!
//! The DLL itself belongs to every Windows, so SDL and others take its absence for a broken system and give up. With
//! a DLL that says no they go on, mostly to ANGLE, which comes along with them and draws with Direct3D.
#![allow(non_snake_case)]
use crate::kernel32::{fail, Bool};
use crate::modules::{api, Handle};
use gunnlod::once;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_PROC_NOT_FOUND: u32 = 127;
const ERROR_INVALID_PIXEL_FORMAT: u32 = 2000;

api! {
    wglCreateContext wglCreateLayerContext wglDeleteContext wglMakeCurrent wglShareLists wglCopyContext
    wglGetCurrentContext wglGetCurrentDC wglGetProcAddress wglSwapLayerBuffers wglSwapBuffers
    wglChoosePixelFormat wglDescribePixelFormat wglGetPixelFormat wglSetPixelFormat
    glGetString glGetError glGetIntegerv
}

unsafe extern "win64" fn wglCreateContext(_dc: Handle) -> Handle {
    once("suttung: OpenGL is not supported. Programs need another way to draw".into());
    fail(ERROR_INVALID_PIXEL_FORMAT, 0)
}
unsafe extern "win64" fn wglCreateLayerContext(dc: Handle, _layer: i32) -> Handle {
    wglCreateContext(dc)
}
unsafe extern "win64" fn wglDeleteContext(_context: Handle) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
/// Having no context is the only thing that works.
unsafe extern "win64" fn wglMakeCurrent(_dc: Handle, context: Handle) -> Bool {
    if context == 0 { 1 } else { fail(ERROR_INVALID_HANDLE, 0) }
}
unsafe extern "win64" fn wglShareLists(_from: Handle, _to: Handle) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn wglCopyContext(_from: Handle, _to: Handle, _what: u32) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn wglGetCurrentContext() -> Handle {
    0
}
unsafe extern "win64" fn wglGetCurrentDC() -> Handle {
    0
}
unsafe extern "win64" fn wglGetProcAddress(_name: *const i8) -> usize {
    fail(ERROR_PROC_NOT_FOUND, 0)
}
unsafe extern "win64" fn wglSwapLayerBuffers(_dc: Handle, _planes: u32) -> Bool {
    fail(ERROR_INVALID_PIXEL_FORMAT, 0)
}
unsafe extern "win64" fn wglSwapBuffers(_dc: Handle) -> Bool {
    fail(ERROR_INVALID_PIXEL_FORMAT, 0)
}
unsafe extern "win64" fn wglChoosePixelFormat(_dc: Handle, _wanted: usize) -> i32 {
    fail(ERROR_INVALID_PIXEL_FORMAT, 0)
}
unsafe extern "win64" fn wglDescribePixelFormat(_dc: Handle, _format: i32, _size: u32, _out: usize) -> i32 {
    fail(ERROR_INVALID_PIXEL_FORMAT, 0)
}
unsafe extern "win64" fn wglGetPixelFormat(_dc: Handle) -> i32 {
    fail(ERROR_INVALID_PIXEL_FORMAT, 0)
}
unsafe extern "win64" fn wglSetPixelFormat(_dc: Handle, _format: i32, _description: usize) -> Bool {
    fail(ERROR_INVALID_PIXEL_FORMAT, 0)
}
// Without a context these answer nothing.
unsafe extern "win64" fn glGetString(_name: u32) -> usize {
    0
}
unsafe extern "win64" fn glGetError() -> u32 {
    0
}
unsafe extern "win64" fn glGetIntegerv(_name: u32, _out: *mut i32) {}
