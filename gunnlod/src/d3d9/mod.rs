//! Direct3D 8 and 9 on top of the objects of Direct3D 11.
//!
//! - `shader` translates shaders of the models 1 to 3, and `fixed` writes those that programs leave to Direct3D.
//!   Both print text that `asm` turns into instructions of model 4.
//! - `settings` has everything that a program can set, and `draw` turns it into the state of Direct3D 11 when something is
//!   drawn.
//! - `resource` has textures, surfaces and buffers with their copies for the program, `formats` their formats, `objects`
//!   shaders, descriptions of vertices and queries, `swap` the pictures for a window, and `blit` draws rectangles.
//! - `factory` is where programs begin. `device` is for both versions, and `common`, `nine` and `eight` have its methods.
#![allow(non_snake_case)]
mod asm;
mod blit;
mod common;
mod device;
mod draw;
mod eight;
mod factory;
mod fixed;
mod formats;
mod nine;
mod objects;
mod resource;
mod settings;
mod shader;
mod swap;

pub use factory::{Direct3DCreate8, Direct3DCreate9, Direct3DCreate9Ex};
