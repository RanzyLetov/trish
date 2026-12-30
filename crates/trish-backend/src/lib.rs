//! Бекенд Trish: поиск, выдача и активация результатов.
//!
//! Бекенд не зависит от GPUI, Wayland и конкретной ОС. Вся системная
//! совместимость подключается через порты из [`system`].

mod backend;
mod search;
pub mod system;

pub use backend::DefaultBackend;
pub use system::SystemPorts;
