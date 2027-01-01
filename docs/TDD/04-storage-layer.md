# Storage Layer – High Throughput Design

**Implementation:** on-disk mail — `crates/chatmail-storage` (Maildir + optional CAS blobs under `{state_dir}/mail/` and `{state_dir}/blobs/`). Hot caches and flush — `crates/chatmail-state` (`quota`, `tracker`, `policy`, `flusher`, `MailboxStore` wired with `StoragePolicy`). Persistence — `crates/chatmail-db` (settings, stats, policy rows; not message bodies).

## Design Goals for High Throughput

- **Mail storage**: Must be filesystem-based (files + symlinks), similar to Dovecot + Postfix. Avoid storing full message bodies in the database.
- **Hot data in RAM**: Users, credentials, quotas, federation rules, endpoint overrides, and all metrics must live primarily in memory.
- **Low-latency operations**: Most reads and many writes should be served from memory with O(1) or O(log n) complexity.
- **Durability**: Periodic flushing / write-ahead logging to database for persistence and recovery.
- **Scalability**: Designed to handle thousands of concurrent connections and high message throughput.

## 1. Mail Storage (Filesystem-based)

### On-disk layout (`chatmail-storage`)

```
{state_dir}/
├── mail/{user}/Maildir/
│   ├── cur/                 # seen messages
│   ├── new/                 # unseen messages
│   ├── tmp/                 # atomic writes + uidlist staging
│   └── chatmail-uidlist     # persistent UID index (Dovecot uidlist parity)
├── blobs/{hh}/{sha256}      # content-addressed payloads (when blob_dedup on)
├── remote_queue/            # outbound federation retry queue (chatmail-delivery)
└── pending_notifications/   # disk-backed push notify jobs (chatmail-push)
```

Per-user mailboxes may also use subfolders (e.g. `folders/DeltaChat/cur|new|tmp`) for IMAP `LIST` / MVBOX.

**Why this model?**
- Fast appends (write file + optional fsync, or hardlink from CAS).
- Good cacheability via the OS page cache.
- `mail_fsync` / `blob_dedup` tunables match Dovecot relay throughput knobs.
- Multi-recipient fan-out can **link** one canonical blob instead of copying bytes.
- Message bodies are **never** stored in the main SQL database.

### `chatmail-storage` modules

| Module | Role |
|--------|------|
| `maildir` | `MailboxStore` — cached paths, policy, listing cache, uidlist, body cache, CAS, fsync coordinator |
| `blob` | Delivery (`deliver_local_messages`), APPEND streaming, multi-recipient hard-link fan-out via persistent `FanoutPool` |
| `body_cache` | Sharded per-user shared-body RAM cache (64 MiB cap) with O(1) atomic refcount reclamation |
| `cas` | `ContentStore` — SHA-256 dedup under `{state_dir}/blobs/` |
| `external_store` | `ExternalStore` trait + `FsStore` default (Madmail `ExternalStore` seam) |
| `storage_policy` | `FsyncMode` (`always` / `optimized` / `never`) + `StoragePolicy` |
| `uidlist` | Stable IMAP UIDs via `chatmail-uidlist` (atomic UID+cache publish, `O_APPEND` tombstones, 250 ms coalesced flush) |
| `maildir_cache` | `MaildirListCache` — two-tier `MailboxMessages` (`base` + `tail`), 500 ms mtime recheck window, race-free concurrent deliver+delete |
| `fsync_batch` | Coalesce inode + directory fsyncs under `mail_fsync = optimized` (single-journal ext4 dedup; no whole-FS `syncfs`) |
| `delivery_batch` | Per-mailbox coordinator for `mail_fsync = never` high-concurrency path |
| `maildir_message` | Flags, list, move, copy, expunge (`delete_known_messages_and_list` zero-clone path) |
| `purge` | Retention / seen / unread purge helpers (`chatmail-tasks`) |
| `inbox` | Inbox listing helper |

`AppState` constructs `MailboxStore::with_policy(StoragePolicy::from_config(mail_fsync, blob_dedup))` at boot (`chatmail-state`).

### Storage policy (`mail_fsync`, `blob_dedup`)

Parsed from `storage.imapsql` in `maddy.conf` (see [`13-configuration.md`](13-configuration.md)):

| `mail_fsync` | Behaviour |
|--------------|-----------|
| `always` | Synchronous `sync_data` + directory fsync on every write |
| `optimized` (default, as in Dovecot) | Coalesced 250 ms batch durability via `FsyncCoordinator`: tracks surviving fan-out hard links (`PendingInode::Fanout`, skipping `fdatasync` if already fetched & expunged), deduplicates directory fsyncs to one per `ext4` filesystem (`EXT4_SUPER_MAGIC`) instead of calling whole-FS `syncfs(2)`, and flushes synchronously on `MailboxStore::Drop` |
| `never` | Skip fsync (relay throughput); uses `DeliveryBatcher` to serialize visibility steps per mailbox |

| `blob_dedup` | Behaviour |
|--------------|-----------|
| `on` (default) | Identical payloads stored once in `blobs/`; maildir entries hardlink |
| `off` | Every message written as a distinct maildir file |

Large APPEND bodies (≥ 64 KiB) stream socket → `tmp/` instead of buffering in RAM. PGP policy scans the first 64 KiB during streaming (`cas::HEADER_SCAN_PREFIX`). SMTP DATA over 256 KiB is spooled to a staged file, checked by the streaming PGP validator, then renamed (one recipient) or hard-linked (group fan-out) into the recipients' maildirs without copying the body through RAM. IMAP FETCH streams bodies from disk in 64 KiB chunks; bodies up to 4 MiB can be served from a shared in-memory cache capped at 64 MiB.

When committing a streamed file with CAS disabled, reopen it with write access
for the durability flush, then close the handle before renaming it into `new/`.
Windows `FlushFileBuffers` rejects read-only handles. Both `always` and
`optimized` modes must preserve the full body through this path.

### Message metadata & big-group fan-out

UID, flags, size, and internal date are cached in `chatmail-uidlist` on disk and in `MaildirListCache` in RAM. The SQL database holds only account/quota/policy rows — not per-message indexes (Madmail go-imap-sql `msgs` table is **not** replicated).

To sustain high fan-out throughput for large Delta Chat groups (200–1,000+ recipients) without lock contention, `readdir` storms, or out-of-order UID publication:

- **Persistent fan-out thread pool (`blob::FanoutPool`)**: Multi-recipient deliveries (`>= 16` recipients) reuse 7 pre-warmed worker threads plus the calling thread (executed via `tokio::task::block_in_place` on multi-threaded runtimes) to hard-link the single canonical payload into every recipient's `new/` directory in parallel.
- **Shared-body cache (`body_cache::BodyCache`)**: Per-user sharded `DashMap` capped at 64 MiB. One `Arc<[u8]>` covers all $K$ recipients of a group message (counted once in the byte budget), reclaimed in O(1) via an atomic refcount when the last online recipient deletes the message.
- **Atomic UID allocation + list-cache publication (`uidlist::pre_register_batch_with_publish`)**: Each mailbox's `MaildirListCache` update executes while still holding its per-mailbox `uidlist` lock (`io_lock -> entry -> list_cache_shard`), preventing concurrent multi-sender deliveries from exposing UID $N+1$ before UID $N$ (RFC 3501 strict monotonic UID visibility). `sync()` snapshots `pre_scan_next_uid` before `readdir` so concurrently pre-registered messages are never pruned, and serializes disk rewrites through `io_lock`.
- **Coalesced `chatmail-uidlist` persistence**: Under `FsyncMode::Optimized`, appends and delete tombstones (`- <uid> :<base_id>`, compacted at 64 tombstones) buffer in memory and flush in parallel every 250 ms (and synchronously on `sync()` / `Drop`) using unique `.chatmail-uidlist.<seq>.tmp` names so concurrent `sync()` and flush calls never collide.
- **Two-tier `MailboxMessages` + warm `MaildirListCache`**: Listings store an immutable `base` (`Arc<Vec<Arc<StoredMessage>>>`) plus a small `tail` (compacted at 32 items) so delivering or expunging recent relay messages in large backlog mailboxes is O(1) without cloning `base`. `MaildirListCache` tracks `in_flight_mutations` and a bounded `recently_deleted` ring so overlapping deliveries and deletes preserve the warm cache without resurrecting deleted IDs, and skips redundant directory `stat` calls within a 500 ms verification window (`MTIME_RECHECK_INTERVAL`).

### Maildir flag filenames on Windows (#254)

Unix writes the standard `message-id:2,S` suffix for a seen message. Windows
reserves `:` in filenames, so Windows writes `message-id!2,S` instead. Unflagged
messages keep their original filename. Readers recognize both suffixes on every
platform so a Windows Maildir remains readable after moving it to Unix. Before
moving a Unix Maildir to Windows, flagged filenames must be converted to the
Windows form while preserving the base ID and `chatmail-uidlist`; this change
does not provide an import/conversion tool. See [Windows filename rules](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file).

Both suffixes are storage metadata: the base ID alone identifies the message in
the UID index. Renaming a message for `\Seen` must preserve its UID, UIDNEXT and
body across a process restart. Listing, lookup, read, move, copy and deletion use
the same filename codec. Unix continues to write standard Maildir names; it
does not rewrite existing mailboxes on startup. Generated base IDs must not
contain either flag delimiter.

### SQLite migration compatibility (#255)

SQLite migration SQL is checked out with LF through `.gitattributes` and
normalized to LF before building SQLx's migrator. This gives new migrations the
same SHA-384 checksum on Windows and Unix, including builds from source archives.

The six SQLite migrations shipped through 2.44.2 have pinned LF hashes. Startup
accepts their exact LF or CRLF hashes, including mixed histories, and matches a
recognized historical checksum in the in-memory migrator. It does not rewrite
`_sqlx_migrations`, re-run applied SQL, or mark failed migrations successful.
Pending migrations execute normally and record LF checksums. Editing a shipped
SQL file cannot expand the historical allowlist because its normalized source
must still match the pin.

The complete applied history is checked before pending SQL runs. Unknown
checksums, unknown versions, and failed migrations remain errors; SQLx's normal
locking and validation also run. PostgreSQL migration behavior is unchanged.
An unrecognized checksum reports backup and compatible-binary guidance rather
than recommending a development database reset.

### Tables created at startup

Because an unknown version is an error, a release that adds a migration cannot be
downgraded: the previous build refuses to start on that database. A new table
that older builds can ignore is therefore added to
`chatmail-db::startup_tables`, not as a migration. Startup creates it when it is
missing, on SQLite and PostgreSQL, and on new, existing, and legacy databases.
An older build leaves the table alone, and its rows are still there after the next
upgrade. `federation_failures`, `bandwidth_site_daily`, and `bandwidth_user_monthly`
are created this way.

This covers new tables only. Changing an existing table still needs a migration.

## 2. In-Memory Hot Data Architecture

All frequently accessed data is loaded into memory at startup and kept consistent via **write-through** or **write-behind** strategies.

### Core In-Memory Structures

| Component              | Structure                          | Update Strategy          | Flush to DB          | Notes |
|------------------------|------------------------------------|--------------------------|----------------------|-------|
| **Credentials**        | `AuthCache` (`username → hash`)    | Write-through            | On create/delete     | Blocklist set + JIT flag; not full user objects |
| **JIT coalescing**     | `jit_flights` (`DashMap`)          | Per-login mutex          | —                    | Concurrent JIT logins coalesce on one DB create |
| **Quotas**             | `QuotaCache` (`Arc`)               | Write-through            | Periodic + on change | Hot-path quota checks |
| **Federation policy**  | `FederationPolicyCache`            | Write-through            | On add/remove        | Global ACCEPT/REJECT + per-domain rules |
| **Silent dismiss**     | `FederationSilentDismissCache`     | Write-through            | On add/remove        | Outbound domains accepted but not delivered |
| **Endpoint overrides** | `EndpointOverrideCache` (`DashMap`, 2s TTL) + DB (`chatmail-db::endpoint_cache`) | Read-through TTL cache   | On admin change      | Avoids per-delivery SQLite reads while picking up CLI/admin updates within 2s |
| **Push device tokens** | `PushNotifier::token_cache` (`DashMap`) | Hydrated + write-through | On `SETMETADATA` / 410 | Eliminates per-recipient SQLite reads & writes on group fan-out |
| **FederationTracker**  | `Arc<FederationTracker>`           | In-memory increments     | Every 30s            | High-frequency updates |
| **Message Counters**   | Atomic counters + struct           | In-memory                | Every 30s            | `sent`, `received`, push stats, etc. |
| **Network bytes**      | `BandwidthTracker`                 | In-memory increments     | Every 30s (`flusher`) | Adds deltas; not loaded at boot |
| **INBOX modseq**       | `EventBus` + `mailbox_modseq` DB   | In-memory + periodic     | Every 30s (`flusher`) | Monotonic change-ids for future CONDSTORE |
| **Settings**           | DB source of truth                 | Per-request / hydrate    | On admin change      | Hot paths use `AppState` fields, not full settings RAM |

### Loading Strategy at Startup (`AppState::hydrate`)
1. Load **credentials + blocklist + JIT flag** into `AuthCache`.
2. Load **quotas** and compute current usage from filesystem or cached values.
3. Load **federation policy**, **silent dismiss**, and **mailbox modseq** seeds.
4. Warm up `FederationTracker` from last flushed DB state.
5. Construct `MailboxStore` with `StoragePolicy` from config (`mail_fsync`, `blob_dedup`).

### Update & Sync Strategy

#### For User Operations (Create / Delete)
- **Create user**:
  1. Insert into in-memory `HashMap` immediately.
  2. Return success to caller.
  3. Asynchronously persist to database (or on next flush).
- **Delete user**:
  1. Mark as deleted in memory (or remove).
  2. Schedule filesystem cleanup + DB delete.
  3. Block re-registration via blocklist (also in memory).

This allows very fast user provisioning under high load.

#### For Metrics & High-Frequency Data
- All counters and `FederationTracker` are updated **purely in memory**.
- A background flusher task runs every **30 seconds** (or configurable) and does batch UPSERTs to the database.
- On graceful shutdown, force flush everything.

This pattern reduces database write pressure compared with per-message SQL writes.

## 3. Database Role (Reduced)

The SQL database (SQLite or PostgreSQL) is used for:
- Durability and recovery after restart/crash
- Complex queries (admin listing, search)
- Long-term audit (if logging enabled)
- Federation rules and endpoint overrides (as source of truth)

**It is not** the primary path for mail delivery or quota checks.

## 4. Concurrency & Safety

- All in-memory structures protected by `tokio::sync::RwLock` or `std::sync::RwLock`.
- Write operations that need durability go through a single writer task or use channels.
- Use `dashmap` or similar for high-concurrency maps if contention becomes an issue.

## 5. Benefits for High Throughput

- Message delivery path touches almost no database after initial load.
- Quota checks are pure memory + filesystem `stat`.
- Federation policy evaluation is O(1) in RAM.
- User authentication can be served from memory cache.
- Background flushing keeps disk I/O predictable and batched.

## Implementation Notes (Rust)

- Use `dashmap` for `jit_flights` (concurrent JIT login coalescing).
- Consider `notify` crate or inotify for filesystem-based quota if needed.
- Implement a `PersistenceManager` actor/task that handles periodic flushing.
- On startup, have a clear "hydration" phase with progress logging.

This design follows patterns used by traditional mail stacks (Postfix + Dovecot) while keeping chatmail's admin and federation features.

## Implementation references

Index: [`CONTEXT.md`](CONTEXT.md).

| Concern | madmail-v2 | madmail | cmrelay | cmdeploy | stalwart |
|---------|-------------|---------|---------|----------|----------|
| Maildir / blob store | `crates/chatmail-storage/` (`blob`, `cas`, `external_store`) | [`fsstore.go`](../../context/madmail/internal/go-imap-sql/fsstore.go), [`external_store.go`](../../context/madmail/internal/go-imap-sql/external_store.go) | Dovecot maildir | [`dovecot.conf.j2`](../../context/cmdeploy/src/cmdeploy/dovecot/dovecot.conf.j2) | [`crates/email/src/message/`](../../context/stalwart/crates/email/src/message/) |
| Delivery → mailbox | `blob::deliver_local_messages` | [`delivery.go`](../../context/madmail/internal/go-imap-sql/delivery.go) | [`inbound.rs`](../../context/cmrelay/src/filtermail/src/inbound.rs) | LMTP | [`delivery.rs`](../../context/stalwart/crates/email/src/message/delivery.rs) |
| UID stability | `uidlist::UidListStore` | go-imap-sql positional UIDs | Dovecot uidlist | Dovecot uidlist | — |
| `mail_fsync` / dedup | `storage_policy`, `fsync_batch`, `delivery_batch` | — | Dovecot `mail_fsync` | Dovecot config | CAS store |
| In-memory quota | `chatmail-state::quota` | [`quota/cache.go`](../../context/madmail/internal/quota/cache.go) | — | Dovecot `quota` plugin | [`queue/quota.rs`](../../context/stalwart/crates/smtp/src/queue/quota.rs) |
| Federation rules RAM | `chatmail-state::policy` | [`federationtracker/`](../../context/madmail/internal/federationtracker/) | — | — | — |
| Endpoint cache | `chatmail-db::endpoint_cache` | [`endpoint_cache/`](../../context/madmail/internal/endpoint_cache/) | — | — | — |
| DB models | `chatmail-db/migrations/` | [`models.go`](../../context/madmail/internal/db/models.go) | [`migrate_db.py`](../../context/cmrelay/src/filtermail/python/chatmaild/migrate_db.py) | — | [`crates/store/`](../../context/stalwart/crates/store/) |

## Related RFCs

Message and mailbox semantics (Maildir itself is de-facto standard, not an RFC). Index: [`RFC/README.md`](RFC/README.md).

| RFC | Topic | Local |
|-----|-------|-------|
| [5322](https://datatracker.ietf.org/doc/html/rfc5322) | Message headers/metadata (Message-ID, dates) | [rfc5322.txt](RFC/rfc5322.txt) |
| [3501](https://datatracker.ietf.org/doc/html/rfc3501) | IMAP mailbox model (UID, flags, APPEND) | [rfc3501.txt](RFC/rfc3501.txt) |

All local files: [`RFC/README.md`](RFC/README.md). Regenerate: [`RFC/download-rfcs.sh`](RFC/download-rfcs.sh).
