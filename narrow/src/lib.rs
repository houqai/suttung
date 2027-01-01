//! Programs of 32 bits in a process of 64 bits.
//!
//! The processor can run both kinds of code in one process, and Rosetta can do that too. A far jump switches
//! between them. So the functions for programs of 64 bits serve the others as well:
//! - `low` keeps everything that a program can get to see in the lowest 2 GB: heaps, stacks and our own data.
//! - `gate` has the code that switches, and makes functions that a program of 32 bits can call.
//! - `types` knows how parameters and structures look like on both sides, and converts them.
//!
//! All of this is off for programs of 64 bits.
pub mod gate;
pub mod low;
pub mod types;

pub use arity;
pub use arity::slot;
pub use gate::{call, is_on, Slot};
pub use types::{function_at, method, Arg, List, Shape, Signature};

/// The pointer to one of our functions, whose type has the parameters.
#[macro_export]
macro_rules! function {
    ($($name:tt)*) => { $crate::arity::pointer!($($name)*) };
}

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: low::Allocator = low::Allocator;
/// The address of one of our functions as the program can call it.
#[macro_export]
macro_rules! address {
    ($f:ident) => {
        if $crate::is_on() {
            $crate::slot!($f).expect("nobody has described its parameters").publish()
        } else {
            $f as *const () as usize
        }
    };
}
