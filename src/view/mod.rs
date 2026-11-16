//! The calendar views' logic, without a window: which days a view shows
//! ([`period`]), what happens on them ([`occurrence`]), where each event
//! goes ([`grid`]) and how the view pages by gesture ([`pan`]). The GPUI
//! views in `src/ui/` map this to elements and input to actions.

pub mod accounts;
pub mod color;
pub mod create;
pub mod density;
pub mod edit;
pub mod goto;
pub mod grid;
pub mod list;
pub mod occurrence;
pub mod pan;
pub mod panel;
pub mod period;
pub mod prefs;
pub mod selection;
pub mod zones;
