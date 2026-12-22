//! Scheduled tasks (design ext-o4-scheduled-tasks.md): a sentence the user wrote, a schedule and a
//! target session; when it falls due the kernel posts the sentence to the session as the user.
//! `spec` holds the schedule shapes, `occurrence` when they fall due, `model` the words and limits,
//! `store` the tables of schema version 12. Nothing calls them yet: the background loop (O4d) and
//! the routes (O4e) come later.

pub mod model;
pub mod occurrence;
pub mod spec;
pub mod store;

#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod tests;
