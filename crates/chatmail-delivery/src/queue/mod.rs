// Copyright (C) 2026 themadorg
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

mod config;
mod store;
mod worker;

#[cfg(test)]
mod tests;

pub use config::QueueConfig;
pub use store::{QueueMeta, QueueStore, MAX_RCPTS_PER_DOMAIN_BATCH};
pub use worker::OutboundQueue;

/// Re-export store failpoints for integration tests in sibling modules.
#[cfg(test)]
pub use store::test_failpoints;
