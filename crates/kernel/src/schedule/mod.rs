//! Scheduled tasks (design ext-o4-scheduled-tasks.md): a sentence the user wrote, a schedule and a
//! target session; when it falls due the kernel posts the sentence to the session as the user.
//! `spec` holds the schedule shapes, `occurrence` when they fall due, `model` the words and limits,
//! `store` the tables of schema version 12, `due` what to do at an instant, `gate` what a run may
//! never do, `tick` the loop that posts, `clock` the clock of tests of the finished program,
//! `routes` the seven routes only the user reaches.

pub mod clock;
pub mod due;
pub mod gate;
pub mod model;
pub mod occurrence;
pub mod routes;
pub mod spec;
pub mod store;
pub mod tick;
pub mod words;

#[cfg(test)]
mod due_tests;
#[cfg(test)]
mod routes_tests;
#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod tests;
