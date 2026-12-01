madmail(1) "@VERSION@" "User Commands"

# NAME

madmail \- Chatmail mail server and operator CLI

# SYNOPSIS

*madmail* [*options*]

*madmail* *run* [*options*]

*madmail* *command* [*subcommand*] [*options*] [*arguments*...]

Common forms:

*madmail* [*--config* _file_] [*--state-dir* _dir_] [*--json*]

*madmail* *install* *--simple* *--ip* _address_ [_options_...]

*madmail* *accounts* *status*

*madmail* *admin-token* [*--raw*]

*madmail* *dkim* [*show*|*check*|*status*]

*madmail* *db* *sqlite-to-postgres* *--dsn* _dsn_ [*options*...]

# DESCRIPTION

*madmail* is a single executable that runs a Chatmail mail server (SMTP,
submission, IMAP, HTTP registration UI, admin API) and provides operator
commands compatible with the Madmail and maddy CLIs.

Invoking *madmail* with no subcommand is equivalent to *madmail run* and
starts network services defined in the configuration file.

Operator subcommands open the configuration and state databases directly
or call the admin API.
They are intended for installation, monitoring, and day\-to\-day
administration on the host where the server runs.

The executable basename (for example *madmail* or *chatmail*) is taken
from *argv[0]*.
It determines default config and state paths, the systemd unit name, the
service user name, and installed man/completion file names when using
*install*.

Extended documentation:
<https://github.com/themadorg/madmail/tree/main/docs/guide/cli>

## Server mode

*run*
	Start SMTP, submission, IMAP, HTTP, and related endpoints.
	Read configuration from *\-\-config* and persistent state from
	*\-\-state\-dir* (alias *\-\-libexec*).

## Installation and lifecycle

*install*
	Write configuration, TLS material, databases, optional systemd unit,
	service user, system\-wide binary, manual page, and shell tab
	completion scripts.
	Use *--system* for a Unix host service with custom paths, or *--local*
	for bootstrap without host changes. *--dry-run* reports the selected
	mode and planned actions. *--skip-user* and *--skip-systemd* remain
	independent opt-outs. Before changing the host, a system install refuses
	a masked unit file, an existing *--state-dir* while the service
	account's home is elsewhere and still exists (repoint it with
	*--user-only* first), and a *--state-dir* that is not a directory of
	its own: a well-known system directory, a directory directly under /,
	a user's home directory, a directory below /etc, /usr, /lib, /bin,
	/sbin, /boot, /dev, /proc, /sys or /run that is not named for madmail,
	a path that resolves to one of these, a directory of root or of a uid
	without an account name that is not empty and whose physical path is
	not named for madmail (such as /var/lib/dpkg; not with *--skip-user*),
	unless it holds only lost+found or the root\-owned marker file
	.madmail\-state that install creates in a state directory it creates,
	or a directory of another named account. Account names
	are looked up with the C library and then with *getent passwd*, so
	accounts from LDAP or sssd count too; *getent* cannot tell a directory
	service that is down from a missing account. It also stops when a
	lookup of the owner of an existing state directory or of the groups of
	the service account reports an error. Install and both repair modes
	check this before they create or change the account.
	See EXAMPLES and NOTES.

	For existing Unix installations, *--user-only* repairs the service account
	and config/TLS/state permissions; *--systemd-only* replaces the unit and
	runs daemon-reload without enabling or starting the service. Both imply
	system mode and preserve config, database, certificates and binary contents.
	Use the original executable name and config/state/binary paths; paths are
	not inferred from config contents. Existing config and state are required;
	unit repair also requires an executable binary and service user/group.
	No domain/IP or non-interactive flag is needed. Preview with *--dry-run*.
	Repeat custom *--cert-path*/*--key-path* values: account repair only
	chowns TLS files at the given paths, and they also decide the unit's
	ProtectHome= setting. Account repair repoints an existing account at the
	existing state directory without moving it. As root, install and
	account repair never read, write or change the owner or mode of a file
	through a link inside the state directory; when the service account
	controls that directory, install opens the database with its effective
	user and group ids. Files they write
	there are owned by the service account (with *--skip-user*, only when
	the file they replace belongs to the service account), and an existing
	file there is given to the service account only when it already belongs
	to the service account or its previous uid.
	A path outside it is not followed through a directory or link
	the service account controls, and a *--binary-path* inside it is
	refused. Unit repair refuses a symlinked or masked unit file.
	These modes conflict with each other, local/cert-only/skip and Windows
	service/firewall flags. Stop the service before account repair. Unit
	customizations belong in drop-ins; a failed reload leaves the written unit.


*uninstall*
	Remove the service, configuration, and data.
	Confirmation is required; use keep flags such as *--keep-data* to
	preserve selected artifacts.
	A config or state directory is removed as a whole only when its name is
	the binary name, or madmail or chatmail optionally followed by a suffix
	starting with - or \_, whatever found it (a unit, discovery, *--state-dir*
	or the config file). From any other config directory only the config file
	is removed, and any other state directory is kept. Well-known system
	directories and user homes are never removed as a whole. A directory that
	contains a path kept by *--keep-data* or *--keep-config* is not removed as
	a whole. A *state_dir* from a config file that is not owned by root, or is
	writable by others, is not used. The plan lists every path removed or left
	in place.

*upgrade*, *update*
	Replace this executable from a signed local file or URL
	(raw binary or .tar.gz / .tgz archive).
	Runs a host preflight (*version*) before stopping services; keeps a
	*.prev* backup and rolls back if the new binary cannot run.
	Use the same Linux release variant you installed (*\-legacy* / *\-musl*
	when required — the default *amd64* build is not universal).
	After replace, may prompt to convert custom *www_dir* Go templates
	to Minijinja (see *html\-migrate*).
	On a terminal, asks before pointing a legacy *maddy* command and unit
	at the stable binary. Answering no leaves that service in place.
	*\-\-json* and a non-terminal session switch it without asking.

*legacy\-migrate*
	Point an existing *maddy* command and systemd unit at the active
	*madmail* binary. *upgrade* and *update* do this themselves after
	asking on a terminal.
	Use this once when an older updater left *maddy.service* on the
	previous executable. Config, state, and accounts stay in place.
	Requires root on Linux. Refuses when more than one Madmail install
	is exposed as a service, or when *ExecStart* is not a single command.

*reload*
	Apply database configuration overrides and restart via the admin API.

*version*
	Print package version and exit.

*status*
	Show server status (connections, registered users, uptime).

## Accounts and access

*accounts*
	Account management: *status*, *info*, *create*, *create\-random*,
	*delete*, *ban*, *unban*, *export*, *import*, *delete\-all*.

*ban\-list*
	List blocklisted usernames (alias for *accounts ban\-list*).

*blocklist*
	Manage usernames blocked from re\-registration.

*create\-user*
	Create a random account and print JSON credentials.

*delete*
	Fully delete a user (credentials, mail, blocklist entry).

*admin\-token*
	Display admin API credentials (optional login QR code).

*admin\-web*
	Enable, disable, or configure the embedded admin web dashboard.

*registration*
	Open or close public account registration.

*registration\-tokens* (*reg\-tokens*, *tokens*)
	Manage invite tokens for account creation.

## Mail policy and delivery

*openrelay*
	Allow or deny non\-local RCPT on unauthenticated inbound SMTP
	(open\-relay\-class; default denied). Subcommands: *status*, *enable*,
	*disable*. Run *reload* after enable/disable on a running server.

*federation*
	Federation policy, domain rules, silent\-dismiss lists, and outbound
	transport allow/block (*transport status [DOMAIN]*, *transport set*). Unset
	transports stay allowed. *transport set \-\-domain* overrides one
	destination; a missing override inherits the global mode. Run *reload*
	after a CLI change on a running server.

*dkim*
	Print outbound federation DKIM selector, signing domain, and the
	TXT to publish at *default.\_domainkey* (*show*; default). *check*
	looks up that TXT in DNS and compares it to the local key. *status*
	summarizes local key presence and DNS match without creating a key.

*db*
	Copy the application SQLite database into PostgreSQL
	(*sqlite-to-postgres*). Does not move Maildir or *sharing.db*.
	Point *driver* at Postgres and restart after a copy.

*endpoint\-cache* (*dns\-cache*)
	Outbound delivery DNS override cache.

*sharing*
	Delta Chat contact share links. *status*, *enable*, and *disable*
	switch the public pages. A saved setting overrides the config file and
	applies on the next HTTP request. A file-only change needs a restart.
	Saved links stay in *sharing.db*.

*message\-size*
	View or set maximum message size limits.

*tasks*
	Scheduled maintenance jobs (message retention, unused accounts, queue
	purge).

*queue*
	Delivery queue management.

## Network and TLS

*port*
	Admin\-panel listener ports and local/public bind mode.

*certificate*
	TLS certificates (Let's Encrypt autocert, file, self\-signed).

*submission\-access*
	SMTP submission access scope (public or local).

*push*
	Delta Chat push notification mode (*auto*, *on*, *off*).

*proxy* (*pr*)
	Shadowsocks circumvention proxy (*status*, *enable*, *disable*,
	*cipher*, *password*).
	Requires *ss_addr* and *ss_password* in the configuration file.
	Port overrides use *port shadowsocks*.
	Run *reload* after changes to apply to a running server.

*iroh*
	Iroh relay and IMAP discovery (*status*, *install*, *enable*,
	*disable*). *install* adds *iroh_relay_url* to the config when
	missing (same idea as *install --enable-iroh*). Runtime toggle is
	*\_\_IROH\_ENABLED\_\_*. Port / local-only use *port iroh*.
	Run *reload* after changes to apply to a running server.

*webimap*, *websmtp*
	Enable or disable WebIMAP and WebSMTP HTTP APIs.

## Customization

*language*
	Website language (*en*, *fa*, *ru*, *es*).

*html\-export*
	Export default HTML/CSS assets to a directory.

*html\-serve*
	Serve the web UI from an external directory (*embedded* reverts to
	built\-in files).

*html\-migrate*
	Convert custom *www_dir* HTML from Go *html/template* syntax to
	Minijinja (interactive; *--yes* for scripts).

*hash*
	Generate password hashes for *pass_table* configuration.

## Shell documentation helpers

*completion* *bash*|*zsh*|*fish*
	Print a tab\-completion script to stdout.

Hidden packager helpers (not shown in default help):
*generate\-man*, *generate\-fish\-completion*.

# OPTIONS

The following options are accepted before every subcommand.

*\-h*, *\-\-help*
	Print a short usage summary and exit.

*\-\-config* _file_
	Configuration file path.
	Overrides the built\-in default when set.
	Environment variable: *CHATMAIL_CONFIG*.
	Default: _/etc/madmail/madmail.conf_ (or a development default when
	that file is absent).

*\-\-state\-dir* _dir_, *\-\-libexec* _dir_
	Persistent state directory (databases, mail storage, ACME state,
	queues).
	Environment variable: *CHATMAIL_STATE_DIR*.
	Default: _/var/lib/madmail_ (or a development default under the
	current working directory).

*\-\-json*
	Emit machine\-readable JSON on standard output for operator
	subcommands.
	Suppresses decorative text and QR codes.
	On failure, a JSON error object is written to standard error and the
	exit status is non\-zero.

Subcommands accept additional options documented in *madmail command
\-\-help* and in the online CLI reference.

# EXIT STATUS

*0*
	Success.

*1*
	General error (configuration, I/O, validation, or remote admin API
	failure).
	An explanatory message is printed to standard error.

# ENVIRONMENT

*CHATMAIL_CONFIG*
	Default configuration file path.
	See *\-\-config*.

*CHATMAIL_STATE_DIR*
	Default state directory.
	See *\-\-state\-dir* and *\-\-libexec*.

*CHATMAIL_<SETTING>*
	Sets an operational setting and protects it from database\-backed
	commands, for example *CHATMAIL_ADMIN_WEB_PATH* or
	*CHATMAIL_SMTP_PORT*.
	Read at start; restart the service after a change.

*CHATMAIL_SMTP_ADDR*, *CHATMAIL_IMAP_ADDR*, *CHATMAIL_HTTP_ADDR*
	Listener address for that service.
	Protects both its port and its bind mode (local only or public).

# FILES

_/etc/madmail/madmail.conf_
	Default main configuration file after system install (actual name is
	/etc/madmail/BINARY.conf where BINARY is the executable basename).

_/etc/madmail/certs/_
	Default TLS certificate and private key directory after install.

_/var/lib/madmail/_
	Default state directory after system install (actual path uses the
	executable basename).

_/var/lib/madmail/configuration\-locks.json_
	Names and sources of the settings the running service protects, without
	values.
	Written at service start; CLI commands honour it.

_/usr/local/bin/madmail_
	Default destination for the binary on system install.

_/usr/share/man/man1/madmail.1_
	Manual page installed by *madmail install* on system installs.

_/usr/share/bash-completion/completions/madmail_
	Bash tab completion installed by *madmail install*.

Zsh tab completion is installed under /usr/share/zsh/site-functions/ using
the executable basename prefixed by an underscore (for example
_/usr/share/zsh/site-functions/madmail_ when the binary is *madmail*).
Installed by *madmail install*.

_/usr/share/fish/vendor_completions.d/madmail.fish_
	Fish tab completion installed by *madmail install*.

_/etc/systemd/system/madmail.service_
	Default systemd unit path after system install.

# EXAMPLES

Simple install on a public IPv4 address (self\-signed TLS by default):

	sudo madmail install --simple --ip 203.0.113.50 --lang en

Install on a DNS hostname with Let's Encrypt (port 80 must be free during
install when certificate issuance runs):

	sudo madmail install --simple --domain mail.example.org --acme-email admin@example.org --lang en

Domain install without *\-\-ip* resolves *$(public_ip)* from DNS (public IPv4
preferred over IPv6 when both exist; pass *\-\-ip* to force an address):

	sudo madmail install --simple --domain mail.example.org --ip 203.0.113.50 --acme-email admin@example.org --lang en

Preview a system install without writing files:

	sudo madmail install --simple --ip 203.0.113.50 --dry-run

Start the server under systemd after install:

	sudo systemctl enable --now madmail
	journalctl -u madmail -n 100 --no-pager

Start manually with explicit paths (local or development layout):

	madmail --config /etc/madmail/madmail.conf run --libexec /var/lib/madmail

Show account summary as JSON for scripting:

	madmail --json accounts status

Print admin API token for scripts:

	TOKEN=$(madmail admin-token --raw --no-qr)

Install bash completion without a full system install:

	madmail completion bash | sudo tee /usr/share/bash-completion/completions/madmail

Enable Shadowsocks and show the client URL:

	madmail proxy enable
	madmail proxy status
	madmail reload

Enable Iroh on an existing install:

	madmail iroh install
	madmail iroh status
	madmail reload

Print the DKIM TXT to publish at *default.\_domainkey*, then verify DNS:

	madmail dkim show
	madmail dkim check
	madmail dkim status

# OPERATOR WEBHOOKS

Show or move the admin API mount with *madmail admin-api path*.
*--reset* deletes the database override. A running server is asked to
remount at the path that is still mounted, then at the built-in path.
A refused remount keeps the saved path and the command still succeeds.
A file or environment *admin_path* protects the value.

Enable the embedded dashboard with *madmail admin-web enable* and apply
HTTP route changes with *madmail reload*. In Services, configure Operator
webhooks, save, and send a test. The service is disabled by default.
Use *madmail admin-token --no-qr* for admin API credentials.

The authenticated RPC resource */admin/services/webhooks* supports GET
(redacted settings/counters), PUT (partial updates), and POST with
*{"action":"test"}*. Send the envelope to the configured admin API path,
placing the Bearer token inside its *headers.Authorization* field.
There is no dedicated webhooks CLI command.

Registration events report successfully created JIT, web, and admin API
accounts; host-side CLI account creation does not emit an event. Quota
alerts report username, usage, limit, incoming size, and rejection path,
with one alert per username per hour. Passwords, message bodies, and
invitation identifiers are excluded.

Receivers use HTTPS (HTTP only for loopback testing). Optional signing
uses *X-Madmail-Signature: sha256=<hex>* over the raw JSON body with
HMAC-SHA256. A secret omitted from PUT is preserved; an empty string clears
it. Secrets are never returned. Receiver automation must handle retries
and enforce its own replay protection.

Settings persist and apply immediately. Default timeout is 5 seconds
(range 1-30); default additional retries are 2 (range 0-5). Transport
errors, HTTP 429 and 5xx retry with bounded exponential backoff. Other
statuses fail without retry; redirects are disabled.

Delivery is asynchronous and best-effort. Queue capacity is 256 events;
quota deduplication retains up to 4096 usernames. Pending notifications,
deduplication state and delivery counters reset on process restart.
Failures never alter the mail/authentication result. Logs exclude receiver
URLs, secrets, usernames and payloads and follow the No-Log policy.

Full API envelopes, payloads, counters and receiver guidance are in
docs/guide/operator-webhooks.md (also linked from the online CLI reference).

# NOTES

*install* requires root for system installs (service user, binary copy,
systemd unit, man page, and completions).
Use explicit non\-FHS *\-\-config\-dir* and *\-\-state\-dir* for local
installs that skip those steps.

Interactive *install* (without *\-\-simple* or *\-\-non\-interactive*) may
not be available in all builds; use *\-\-simple* or *\-\-non\-interactive*
in scripts.

When *install* fills *$(public_ip)* from a domain (no *\-\-ip*), dual\-stack
DNS prefers a public IPv4 address for TURN and discovery. Use *\-\-ip* for
IPv6\-only hosts or to pin a specific address.

Operational settings resolve in this order: environment
(*CHATMAIL_<SETTING>*), an explicit configuration file setting (a
*settings* block entry in a .conf file, or a top\-level registry key in a
TOML file), the database, then built\-in defaults.
Listener lines and other module directives in the configuration file are
defaults that database values override.
A command that would change a setting protected by the environment or an
explicit file setting exits with status 1 and a *configuration_locked*
error; change that source and restart the service.

When *\-\-json* is set, successful operator commands print a single JSON
object on standard output.
See the online JSON schema guide in the repository docs/guide/cli/
directory.

# CAVEATS

TLS with a public IP relay often uses self\-signed certificates or
*turn_off_tls* unless *\-\-auto\-ip\-cert* and a valid ACME contact email
are supplied.
Delta Chat clients may need to accept self\-signed certificates on such
relays.

Replacing the running binary in place while the server is active is
unsafe.
Use *upgrade* or stop the service before overwriting the executable.

# BUGS

Report issues at
<https://github.com/themadorg/madmail/issues>.

# SEE ALSO

*systemctl*(1),
*journalctl*(1),
*mandb*(8)

Online CLI reference:
<https://github.com/themadorg/madmail/tree/main/docs/guide/cli>

Install guide:
<https://github.com/themadorg/madmail/tree/main/docs/guide/install.md>