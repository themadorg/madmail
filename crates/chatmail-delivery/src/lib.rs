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

pub mod dkim;
mod dsn;
mod failure_stats;
mod federation_http;
mod federation_smtp;
pub mod queue;
pub mod router;
pub mod transport;

pub use queue::{OutboundQueue, QueueConfig, QueueMeta, QueueStore};
pub use router::{outbound_queue, start_outbound_queue, DeliveryContext, OutboundJob};
pub use transport::DeliveryOutcome;
