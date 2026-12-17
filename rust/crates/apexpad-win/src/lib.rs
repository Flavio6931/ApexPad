//! Capa nativa Windows de ApexPad: HID overlapped, ViGEmBus, HidHide IOCTL, IPC, Win32 extendido y prioridad real.

pub mod hid;
pub mod hidhide;
pub mod pipe;
pub mod sys;
pub mod vigem;
pub mod win_ext;
