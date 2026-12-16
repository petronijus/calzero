//! The calendar views' logic, without a window: which days a view shows
//! ([`period`]), what happens on them ([`occurrence`]), where each event
//! goes ([`grid`]) and how the view pages by gesture ([`pan`]). The GPUI
//! views in `src/ui/` map this to elements and input to actions.

pub mod accounts;
pub mod agenda;
pub mod art;
pub mod away;
pub mod calls;
pub mod clock;
pub mod color;
pub mod commands;
pub mod create;
pub mod dates;
pub mod density;
pub mod description;
pub mod edit;
pub mod emoji;
pub mod glide;
pub mod goto;
pub mod grid;
pub mod inbox;
pub mod list;
pub mod motion;
pub mod occurrence;
pub mod pan;
pub mod panel;
pub mod period;
pub mod prefs;
pub mod quickadd;
pub mod search;
pub mod selection;
pub mod settings;
pub mod zones;
