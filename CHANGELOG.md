# [2.52.0](https://github.com/themadorg/madmail/compare/v2.51.0-unstable...v2.52.0-unstable) (2027-01-01)

### Features

* **turn:** count the bytes of relayed calls ([9d47a23](https://github.com/themadorg/madmail/commit/9d47a23e4a2a0e701f24c7d691455d404595738d))

### Bug Fixes

* **admin:** leave calls out of the totals per account ([48f55f3](https://github.com/themadorg/madmail/commit/48f55f381617c170cedb3899ce00a65231efebc0))

# [2.51.0](https://github.com/themadorg/madmail/compare/v2.50.0-unstable...v2.51.0-unstable) (2027-01-01)

### Features

* **admin:** count network bytes for the server and per account ([53f51ba](https://github.com/themadorg/madmail/commit/53f51bae7efa3a5421f0603ff25ec30b8e7ecdf2)), [#63](https://github.com/themadorg/madmail/issues/63)

### Bug Fixes

* **admin:** make bandwidth flushes run one at a time ([92a137a](https://github.com/themadorg/madmail/commit/92a137a48bd0549cffebfdbf1d7345aaffe1b688))
* **db:** create the bandwidth tables at startup ([8df1aea](https://github.com/themadorg/madmail/commit/8df1aea75f69a00f739d39e73fbfbf7fd5ab1c2e))

# [2.50.0](https://github.com/themadorg/madmail/compare/v2.49.6-unstable...v2.50.0-unstable) (2027-01-01)

### Features

* **federation:** count outbound failures by reason ([7c2c0de](https://github.com/themadorg/madmail/commit/7c2c0de35a0ae554813b0b8ff939422cf686a354)), [#285](https://github.com/themadorg/madmail/issues/285)

### Bug Fixes

* **db:** create the federation\_failures table at startup ([116cc48](https://github.com/themadorg/madmail/commit/116cc48d5e9724e32f00b6f450345767a3c2bbf1))
* **federation:** count refusals by the peer as remote\_rejected ([17101d1](https://github.com/themadorg/madmail/commit/17101d14d956746857715586d29f5790b241582f))

# [2.49.6](https://github.com/themadorg/madmail/compare/v2.49.5-unstable...v2.49.6-unstable) (2027-01-01)

### Bug Fixes

* **cli:** give mail folders created as root to the service user ([487c76c](https://github.com/themadorg/madmail/commit/487c76ce417250fda75aea1699c8704491307196)), [#299](https://github.com/themadorg/madmail/issues/299)

# [2.49.5](https://github.com/themadorg/madmail/compare/v2.49.4-unstable...v2.49.5-unstable) (2026-12-25)

### Bug Fixes

* **cli:** explain read-only errors from html-export and html-serve in Docker ([7840080](https://github.com/themadorg/madmail/commit/78400801df7db564e2dfe0318a37e605d7ff033f))

# [2.49.4](https://github.com/themadorg/madmail/compare/v2.49.3-unstable...v2.49.4-unstable) (2026-12-25)

### Bug Fixes

* keep one pending push notification per address and token ([36fd9fa](https://github.com/themadorg/madmail/commit/36fd9fa97df364d1c7977d291d2673017c812ef4)), [#288](https://github.com/themadorg/madmail/issues/288)

# [2.49.3](https://github.com/themadorg/madmail/compare/v2.49.2-unstable...v2.49.3-unstable) (2026-12-22)

### Bug Fixes

* **db:** start with PostgreSQL again ([621127e](https://github.com/themadorg/madmail/commit/621127ef07d76bc40cc6d65f4fca2bd1b75f02a3)), [#293](https://github.com/themadorg/madmail/issues/293)

# [2.49.2](https://github.com/themadorg/madmail/compare/v2.49.1-unstable...v2.49.2-unstable) (2026-12-20)

### Bug Fixes

* **storage:** gate unix-only fsync helpers for Windows -D warnings builds ([f15b97f](https://github.com/themadorg/madmail/commit/f15b97fa2ba63e131ecf6bfeb9d743ed79504d65))

### Performance Improvements

* **storage,delivery,imap,smtp,fed,push:** optimize big-group local and federated messaging ([6e054f6](https://github.com/themadorg/madmail/commit/6e054f6e8aea949c1033edf5c2ce3c97680bcc7f))

# [2.49.1](https://github.com/themadorg/madmail/compare/v2.49.0-unstable...v2.49.1-unstable) (2026-12-18)

### Bug Fixes

* **upgrade:** ask systemd whether iroh-relay.service is loaded ([a23b627](https://github.com/themadorg/madmail/commit/a23b62749d468e3e86427a75919ac12a580cb0d3))
* **upgrade:** skip iroh-relay.service when its unit is not installed ([da8f2d2](https://github.com/themadorg/madmail/commit/da8f2d25f0a84cbb60e70194a97ba81f6143a370)), [#242](https://github.com/themadorg/madmail/issues/242)

# [2.49.0](https://github.com/themadorg/madmail/compare/v2.48.0-unstable...v2.49.0-unstable) (2026-12-14)

### Features

* **tls:** use aws-lc-rs to enable PQC certificate negotiation ([c0a2e12](https://github.com/themadorg/madmail/commit/c0a2e1231ddf9df438d0a562c7632f314ef97c24))

# [2.48.0](https://github.com/themadorg/madmail/compare/v2.47.8-unstable...v2.48.0-unstable) (2026-12-10)

### Features

* **upgrade:** add --approve-unverified for local binaries ([28a7199](https://github.com/themadorg/madmail/commit/28a7199a104147a1c23d8f40d59c0a3333704a9f))

# [2.47.8](https://github.com/themadorg/madmail/compare/v2.47.7-unstable...v2.47.8-unstable) (2026-12-10)

### Bug Fixes

* **delivery:** accept P-384 certificates on outbound SMTP STARTTLS ([3825267](https://github.com/themadorg/madmail/commit/3825267dda47c1510d14af7efbf3dd78c766e961))
* **pgp:** allow bounces with a null envelope sender ([2b4080f](https://github.com/themadorg/madmail/commit/2b4080f1e0eaed52fd78a4d63502759c3cfb6f3d))
* **smtp:** accept RCPT after a null reverse-path ([c1692b3](https://github.com/themadorg/madmail/commit/c1692b3700d8146c03a8c5b9e1078d360e941331))

# [2.47.7](https://github.com/themadorg/madmail/compare/v2.47.6-unstable...v2.47.7-unstable) (2026-12-07)

### Bug Fixes

* **storage:** fix maildir listing cache race and Windows staged fsync ([a19caa2](https://github.com/themadorg/madmail/commit/a19caa2386bae1b07c535ce865274e324d2c7a38)), [#115](https://github.com/themadorg/madmail/issues/115)

### Performance Improvements

* **smtp,imap,pgp,storage:** stream large attachments with constant 64 KiB memory ([05ac61e](https://github.com/themadorg/madmail/commit/05ac61eda24aa3dbc7ceda24f5e74e8f9bea1a1a))
* **storage,imap,smtp:** optimize large-group fan-out, fsync batching, body caching, and SMTP pipelining ([81b8411](https://github.com/themadorg/madmail/commit/81b841150438d64ba404862e2d73131dd5c1e971)), [#115](https://github.com/themadorg/madmail/issues/115), [#233](https://github.com/themadorg/madmail/issues/233)

# [2.47.6](https://github.com/themadorg/madmail/compare/v2.47.5-unstable...v2.47.6-unstable) (2026-12-07)

### Bug Fixes

* **imap,storage:** fix \>256 STORE leak, fan-out 451 race, orphan CAS blobs, and O(N^2) maildir I/O ([bc831ed](https://github.com/themadorg/madmail/commit/bc831ed12d4ad858da50a9e717c6200705aa429b))

# [2.47.5](https://github.com/themadorg/madmail/compare/v2.47.4-unstable...v2.47.5-unstable) (2026-12-05)

### Bug Fixes

* **imap:** return all messages in FETCH ranges ([e91bfe9](https://github.com/themadorg/madmail/commit/e91bfe98f14f2756728514dabcd7d1e5b6688dd8)), [#262](https://github.com/themadorg/madmail/issues/262)

# [2.47.4](https://github.com/themadorg/madmail/compare/v2.47.3-unstable...v2.47.4-unstable) (2026-12-01)

### Bug Fixes

* **landing:** use email in the Persian agent button ([45058f7](https://github.com/themadorg/madmail/commit/45058f7ce2caa859525b18c9c62eeeb7a22981bd))

# [2.47.3](https://github.com/themadorg/madmail/compare/v2.47.2-unstable...v2.47.3-unstable) (2026-12-01)

### Bug Fixes

* **landing:** link the animated AI inbox button to the guide ([537cb9d](https://github.com/themadorg/madmail/commit/537cb9dfa9ec761e51481fec2d6945858c8211e5))

# [2.47.2](https://github.com/themadorg/madmail/compare/v2.47.1-unstable...v2.47.2-unstable) (2026-12-01)

### Bug Fixes

* **landing:** make the Airmail redesign opt-in ([3e7cf14](https://github.com/themadorg/madmail/commit/3e7cf14dc461351b7b4b4f91f448ac3e0cfa6b0c))

# [2.47.1](https://github.com/themadorg/madmail/compare/v2.47.0-unstable...v2.47.1-unstable) (2026-12-01)

### Bug Fixes

* allow unused systemd migration helpers on Windows ([6a378c3](https://github.com/themadorg/madmail/commit/6a378c331fa49f7cbe7c55d966c56c54259e2522))
* ask before switching a leftover maddy service ([2d49f7a](https://github.com/themadorg/madmail/commit/2d49f7ac54d4a50721d099b6104c8d3dde2effb3))
* point legacy maddy services at the active madmail binary ([2a52172](https://github.com/themadorg/madmail/commit/2a521727a0f39d1734bfb2a540aff2af63ca99f0)), [#244](https://github.com/themadorg/madmail/issues/244)
* **legacy-migrate:** skip unreadable units and never run foreign binaries ([feedbf6](https://github.com/themadorg/madmail/commit/feedbf672fd742db5af808c9aa8ea8dc02a9d9c3))
* **pgp:** require real PGP/MIME structure for encryption gate ([9d87ac9](https://github.com/themadorg/madmail/commit/9d87ac904de79a2ac6ebaf2590b08ece5637a2a7))
* **pgp:** require the full RFC 3156 structure and a real mailer-daemon sender ([40dc80b](https://github.com/themadorg/madmail/commit/40dc80bf8f54775788a8e1fc80d70500016f878e))

# [2.47.0](https://github.com/themadorg/madmail/compare/v2.46.1-unstable...v2.47.0-unstable) (2026-12-01)

### Features

* **landing:** Airmail design tokens and base styles ([0ebb2e8](https://github.com/themadorg/madmail/commit/0ebb2e8864796a1fa5bbb1b63b5f259e0f55c750))
* **landing:** English, Persian, Spanish and Russian editions ([e8b904d](https://github.com/themadorg/madmail/commit/e8b904dd3ab38e2e344881a38e61196efd917452))
* **landing:** localize and square the docs, blog and release chrome ([569cc78](https://github.com/themadorg/madmail/commit/569cc78070aeed9577ff27963bc080d4f197f988))
* **landing:** localized metadata, structured data and crawler files ([a757002](https://github.com/themadorg/madmail/commit/a757002a7faa2e35af99bf5c8105bd586abb9e65))
* **landing:** redesign the home page as Madmail's own mail ([bdfa0a5](https://github.com/themadorg/madmail/commit/bdfa0a52a961ffba4beb6d6c5d3cd7e834d61db0))

### Bug Fixes

* **landing:** tag localized docs header labels with their language ([bebf3f8](https://github.com/themadorg/madmail/commit/bebf3f866a13bf2e34f65e0e62e2bd4ccedfa013))
* **windows:** add no\_turn to newer InstallArgs and open the configured TURN relay range ([bed251f](https://github.com/themadorg/madmail/commit/bed251f56eb2697ff7e6b06f17f73f033a3625ed))
* **windows:** open TURN media UDP range; installer TURN option ([d7e75ce](https://github.com/themadorg/madmail/commit/d7e75cebb52c505b4ad75da52d7918acfec228e4))

# [2.46.1](https://github.com/themadorg/madmail/compare/v2.46.0-unstable...v2.46.1-unstable) (2026-11-30)

### Bug Fixes

* drop a needless borrow in admin-api path reset ([5cba907](https://github.com/themadorg/madmail/commit/5cba90731be2b27f371480f97fefb0daea445bec))
* reject admin paths that collide with POST routes ([77b5437](https://github.com/themadorg/madmail/commit/77b54376c87cb2d8e939b960ec7ddd0adacb217b))
* remount the admin API when its path changes ([1fb0a0b](https://github.com/themadorg/madmail/commit/1fb0a0b95b83e65ebb0f01c1ef5e04507026b2e8)), [#252](https://github.com/themadorg/madmail/issues/252)

# [2.46.0](https://github.com/themadorg/madmail/compare/v2.45.0-unstable...v2.46.0-unstable) (2026-11-30)

### Features

* add a global contact-sharing switch ([569b7b7](https://github.com/themadorg/madmail/commit/569b7b72a72b0a9ff73188d20c586ea7e4f06af8)), [#247](https://github.com/themadorg/madmail/issues/247)

# [2.45.0](https://github.com/themadorg/madmail/compare/v2.44.3-unstable...v2.45.0-unstable) (2026-11-26)

### Features

* **www:** add the web client to the site navigation, hidden by default ([0015cfe](https://github.com/themadorg/madmail/commit/0015cfebbf7990ed25f92c2b16f46a16000c704a))
* **www:** automatic colour mode, with an explicit control ([209faf8](https://github.com/themadorg/madmail/commit/209faf8a9da665422633c256860b8074e3077579))
* **www:** declare the role variables the web client markup references ([38ee0da](https://github.com/themadorg/madmail/commit/38ee0da790667c70ec3ec5e17ebf4e668a27a9a1))
* **www:** light/dark toggle with an opt-in theme default ([d7aee45](https://github.com/themadorg/madmail/commit/d7aee450c48ebe43a77ca93e05e9e599289ba116))
* **www:** link the documentation from the main navigation ([18c5ebd](https://github.com/themadorg/madmail/commit/18c5ebd310edea8d4fad8d5552da2468580d5cbe))
* **www:** route pill colours through palette variables ([e4ba6a5](https://github.com/themadorg/madmail/commit/e4ba6a52d370951aae245974ba4ef2289c224747))
* **www:** route themeable values through custom properties ([f4da034](https://github.com/themadorg/madmail/commit/f4da0348bf6e6b3e15c6a993d0a35eccb13df222))
* **www:** tell visitors the web client is a work in progress ([f87d753](https://github.com/themadorg/madmail/commit/f87d753cc444b9212e0687f752b1b9d7ed67bf76))

### Bug Fixes

* **themes:** match the code header band to the code block ([6997c33](https://github.com/themadorg/madmail/commit/6997c33ad8aec43d0817fa897b1270988128a893))
* **themes:** validate the switcher's destination and palette name ([cfe3d53](https://github.com/themadorg/madmail/commit/cfe3d53a5e938512ab1e7903fe990e81e8bfb7be))
* **www:** add the light class so selecting light takes effect ([9f8325e](https://github.com/themadorg/madmail/commit/9f8325e93f98ad8b1bf08a29b59c73796997d87b))
* **www:** declare the favicon on every page ([1b0bbcb](https://github.com/themadorg/madmail/commit/1b0bbcb265b38f34875be09fbe7bd07c0a5ad6fe))
* **www:** drop the hover fill from the colour mode control ([bcbe8ef](https://github.com/themadorg/madmail/commit/bcbe8ef860cc509d710b8a752c87582e9bbe787b))
* **www:** follow new channel messages the way chats already do ([d16ffca](https://github.com/themadorg/madmail/commit/d16ffca7cfe6d7903bfc1e787492fb43fac2337f))
* **www:** follow the colour preference without JavaScript ([f6446ab](https://github.com/themadorg/madmail/commit/f6446abd037a84bd8cb6b1096e71ab541e987946))
* **www:** give the warning badges a legible foreground ([7c0b4f8](https://github.com/themadorg/madmail/commit/7c0b4f89fc8252fd76410879307c52ed154ff44a)), [#8](https://github.com/themadorg/madmail/issues/8), [#9](https://github.com/themadorg/madmail/issues/9)
* **www:** keep link contrast on hover ([468c2c7](https://github.com/themadorg/madmail/commit/468c2c72ae7e8eb700f7b323e13b1aaf6ceae33e))
* **www:** let the mode control take the default focus ring ([f705edf](https://github.com/themadorg/madmail/commit/f705edff669cf2eceb037935bb74d2aa1b7c59c5))
* **www:** limit the pill knobs to the chartreuse badges ([a5f5d3e](https://github.com/themadorg/madmail/commit/a5f5d3e96d32d22e4e731a553ac989d5dabc656d)), [#94](https://github.com/themadorg/madmail/issues/94)
* **www:** make logo.svg well-formed so the favicon can render ([4fda88e](https://github.com/themadorg/madmail/commit/4fda88e5d240d09b4d0b3e85bce7f4a381e9d0a4))
* **www:** point the legacy docs pages at the current palette variable ([b03bcdd](https://github.com/themadorg/madmail/commit/b03bcdd80d742ba919ff7e1bda7f5763b0c19560))
* **www:** remove the white veil from status pills and code headers ([583ba3e](https://github.com/themadorg/madmail/commit/583ba3ee46a933b7f57346c7077ffafcba6b8c4e))
* **www:** render the admin API table of contents as links ([af7fb95](https://github.com/themadorg/madmail/commit/af7fb95c8b174ca977d1c471e5065ba304df1e3d))
* **www:** route the remaining hardcoded surfaces through hooks ([e5afdb3](https://github.com/themadorg/madmail/commit/e5afdb36c660333afbbdcd0e5dbc58ecd951e093))
* **www:** stop chat bubbles drifting left of the right margin ([8880cd2](https://github.com/themadorg/madmail/commit/8880cd2e0ed2852c7780f24fd0826b998d186f59))
* **www:** stop highlighting elements that are not interactive ([6bedac9](https://github.com/themadorg/madmail/commit/6bedac9311360706e40138206b312a5f9a95891d))
* **www:** style PATCH badges in the admin API docs ([ffb6987](https://github.com/themadorg/madmail/commit/ffb6987d56bbf20b1759230b3858ad7440de24d8))

# [2.44.3](https://github.com/themadorg/madmail/compare/v2.44.2-unstable...v2.44.3-unstable) (2026-11-26)

### Bug Fixes

* **db:** recognize historical SQLite migration line endings ([a316ff1](https://github.com/themadorg/madmail/commit/a316ff1b815387d8b4e16012a5ad7c17a03cd8de)), [#255](https://github.com/themadorg/madmail/issues/255)
* **deps:** update url to 2.5.9 for RUSTSEC-2026-0592 ([22ab886](https://github.com/themadorg/madmail/commit/22ab88697713a36f94b0897dd084235294f96ee4))
* **deps:** update url to 2.5.9 for RUSTSEC-2026-0592 ([de7e7e1](https://github.com/themadorg/madmail/commit/de7e7e19ea7664fbea0c4adbaef0c35f1542112a))
* **storage:** open streamed blobs writable before flushing ([7ec03a7](https://github.com/themadorg/madmail/commit/7ec03a79afc8edb3437a798b387a5efef5488038))
* **storage:** use Windows-safe Maildir flag filenames ([471fef1](https://github.com/themadorg/madmail/commit/471fef11609012aab3eabd20c0f74e0de856d885)), [#254](https://github.com/themadorg/madmail/issues/254)

# [2.44.2](https://github.com/themadorg/madmail/compare/v2.44.1-unstable...v2.44.2-unstable) (2026-11-19)

### Bug Fixes

* update the release SQLite version pins ([f3e2612](https://github.com/themadorg/madmail/commit/f3e2612de772caedc76fa3cedefcf0e70fb84961))
* upgrade sqlx to 0.9.1 for the SQLite advisory ([8851af2](https://github.com/themadorg/madmail/commit/8851af2b22ad288b452045f4efecf0f5ec59f5c6)), [#4516](https://github.com/themadorg/madmail/issues/4516), [#4517](https://github.com/themadorg/madmail/issues/4517)

# [2.44.1](https://github.com/themadorg/madmail/compare/v2.44.0-unstable...v2.44.1-unstable) (2026-11-06)

### Bug Fixes

* **landing:** add agent discovery response headers via Cloudflare ([dafa8da](https://github.com/themadorg/madmail/commit/dafa8da64c215d79066ff2ae1bff8ef0e769cd98))

# [2.44.0](https://github.com/themadorg/madmail/compare/v2.43.0-unstable...v2.44.0-unstable) (2026-11-06)

### Features

* **www:** filter Persian database guide by OS and install method ([7683460](https://github.com/themadorg/madmail/commit/768346042b0923b5a6c800e6543941653d23f9df))
* **www:** switch documentation between available languages ([8690245](https://github.com/themadorg/madmail/commit/869024587d97916566b19a7b9008dfa3572e9f8a))

### Bug Fixes

* **www:** follow admin language for documentation ([2f58441](https://github.com/themadorg/madmail/commit/2f5844194f5473faccdb9d24c3bb566e46dbd6eb))
* **www:** match scrollbars to the page theme ([6fead80](https://github.com/themadorg/madmail/commit/6fead80df9b5b06127e87d0ad8b1aaff3eb71309))
* **www:** use complete HTTPS URLs in deployment commands ([9dede08](https://github.com/themadorg/madmail/commit/9dede088212686c74728ccb49b8792b8103f3b79))

# [2.43.0](https://github.com/themadorg/madmail/compare/v2.42.0-unstable...v2.43.0-unstable) (2026-11-05)

### Features

* **website:** add Persian localization and mobile image viewer ([32cddc4](https://github.com/themadorg/madmail/commit/32cddc4d9592fd7b13fdb3e71d044cce94cf747e))

### Bug Fixes

* **admin:** report stored values and validate paths before writes ([8a0a6c4](https://github.com/themadorg/madmail/commit/8a0a6c427533017be5fd54609090a4124de2c2d3))
* **admin:** validate admin paths before changing settings ([470ad77](https://github.com/themadorg/madmail/commit/470ad77999d52c863e408faeff2785a25ba89bed))
* **config:** enforce deployment configuration precedence ([a6a5a28](https://github.com/themadorg/madmail/commit/a6a5a2873eed48b7e4fda544e7dd63bc5ee006f7))
* **config:** lock settings only from explicit sources ([5f6a2ca](https://github.com/themadorg/madmail/commit/5f6a2ca491a7236b7f1f69e81e8cc36738c70ce4))
* **release:** keep automatic releases within the current major ([5f73fff](https://github.com/themadorg/madmail/commit/5f73fff3af789360da97f387471459fa12142e85))

### BREAKING CHANGES

* explicit environment and configuration-file settings now override stored database values and reject database-backed writes and resets. Remove the controlling setting and restart to restore database management.

# [2.42.0](https://github.com/themadorg/madmail/compare/v2.41.0-unstable...v2.42.0-unstable) (2026-11-05)

### Features

* **deploy:** add Docker Compose project and Helm chart ([4dc7623](https://github.com/themadorg/madmail/commit/4dc7623eb967385c1385cc570f23bd8a77a30156))

### Bug Fixes

* **deploy:** address review findings in chart and compose ([590517d](https://github.com/themadorg/madmail/commit/590517d0ee37c8d296d540fda461b5284ddbc6ca))
* **deploy:** bump the chart to the 2.41.0 release ([6c18a41](https://github.com/themadorg/madmail/commit/6c18a4149fc05b4357aafba6a1b56510a64a70b5))
* **deploy:** keep the defaults working with the published latest image ([2edd0dd](https://github.com/themadorg/madmail/commit/2edd0dd3781fae5898a054f585abff14b67127d4))
* **deploy:** run the Compose service as non-root and lock down its files ([e63842b](https://github.com/themadorg/madmail/commit/e63842b1dc1f086a54f8003b101ac83db95f6140))
* **deploy:** run the Helm chart as non-root and pin the image ([5c8ca0d](https://github.com/themadorg/madmail/commit/5c8ca0db18c017d1c0c34aa809d87b978d2bea54))
* **landing:** link deploy/ files to GitHub from the docs ([14c35b9](https://github.com/themadorg/madmail/commit/14c35b9d2d27bf8fb203f69f5e00ea1809ece5ee))

# [2.41.0](https://github.com/themadorg/madmail/compare/v2.40.0-unstable...v2.41.0-unstable) (2026-11-05)

### Features

* **install:** add isolated user and systemd repair modes ([b0f4fdb](https://github.com/themadorg/madmail/commit/b0f4fdb06f400cd364fbd74e6f1daf930698eaff))

### Bug Fixes

* **install:** accept a half-made state directory madmail created ([56e1cf6](https://github.com/themadorg/madmail/commit/56e1cf65006243227c0b1b7ecb8e1cc1ec5dd81e))
* **install:** check and change files through descriptors as root ([2a6f228](https://github.com/themadorg/madmail/commit/2a6f2287007e648e5f24c378d7cf41edd9a295a2))
* **install:** chown hard-linked mail files in the state walk ([a7689dc](https://github.com/themadorg/madmail/commit/a7689dc4a249777dc165d87377f61eb3594f54f6))
* **install:** chown the state tree by file descriptor ([4e14921](https://github.com/themadorg/madmail/commit/4e1492155a921307fed6b0aa5ce663d6bcb5885a))
* **install:** escape service-controlled paths and print safe manual steps ([e8f0ddb](https://github.com/themadorg/madmail/commit/e8f0ddbb67c4e83f95102dda3f735137b121d299))
* **install:** fail closed on account lookups and refuse system trees ([8b0cfb0](https://github.com/themadorg/madmail/commit/8b0cfb0952e0a16daff71cf3c6d283c2d5d207d4))
* **install:** fail closed when getent answers another question ([c512be3](https://github.com/themadorg/madmail/commit/c512be3fcf8c21c68326462de0cc34a680bdfd7d))
* **install:** follow link hops when deciding a path is in the state tree ([13b3d4f](https://github.com/themadorg/madmail/commit/13b3d4f8f1e983d0e11a0bc4927c5f3d83ed3182))
* **install:** give in-tree files their owner on creation, drop the walk allowlist ([18bc144](https://github.com/themadorg/madmail/commit/18bc14455a97d0e7b7a54c499b7f357b2b4b9f80))
* **install:** handle home paths and failed account migrations ([e453db9](https://github.com/themadorg/madmail/commit/e453db950f5cfbaa50fac843d2ff95460095a6b5))
* **install:** keep full installs safe on existing homes and links ([ed9f90c](https://github.com/themadorg/madmail/commit/ed9f90c04e48706aac7041e10c6cf6f8369cac95)), [#222](https://github.com/themadorg/madmail/issues/222)
* **install:** leave service-tree TLS files to the descriptor walk ([b80b860](https://github.com/themadorg/madmail/commit/b80b860567139d72bcb2ce0c36b2186a7e0aa407))
* **install:** make account and unit repair safe on live installs ([e5b0f14](https://github.com/themadorg/madmail/commit/e5b0f14bf60345fc77b5e1eb6af55948acc89ec2)), [#222](https://github.com/themadorg/madmail/issues/222)
* **install:** never hand another account's files to the service ([f774200](https://github.com/themadorg/madmail/commit/f7742008da6ebf89edd6ba0b822b96d2e7bebf07))
* **install:** quote account names and complete the stop steps ([c0ce482](https://github.com/themadorg/madmail/commit/c0ce482832c301fadd76d732a4c15c03bb35d29e))
* **install:** refuse a state directory that is not madmail's own ([e90f9c3](https://github.com/themadorg/madmail/commit/e90f9c356f03276fc77ca0121c44e9b284de60cf))
* **install:** see NSS accounts and refuse more state directories ([599d74d](https://github.com/themadorg/madmail/commit/599d74db511f825fd2c441edccd413c6fc0fd625))
* **install:** support explicit system installs with custom paths ([b2d2960](https://github.com/themadorg/madmail/commit/b2d29601b7734d425623db4bd14fcb371f950461)), [#216](https://github.com/themadorg/madmail/issues/216)
* **install:** treat any ancestor resolving into the state tree as in-tree ([3421197](https://github.com/themadorg/madmail/commit/342119752172746db593e6b8d751a6955e7f5011))
* **install:** use the DKIM imports on every target ([9178ce1](https://github.com/themadorg/madmail/commit/9178ce1eec632c47e824d1794fcaefa3f3130cc3))
* **install:** write WorkingDirectory= verbatim and guard test binary ([c6df78e](https://github.com/themadorg/madmail/commit/c6df78ec5ace4ebfcee97250bbc373b669798726)), [#220](https://github.com/themadorg/madmail/issues/220)
* **uninstall:** apply the dedicated-directory rule to every source ([ac2524f](https://github.com/themadorg/madmail/commit/ac2524fa75a737f34835a33b75a99c91a89aae58))
* **uninstall:** fail closed on untrusted groups and remove trees through descriptors ([848c668](https://github.com/themadorg/madmail/commit/848c6685fac5826cda8749abe76b4aa84ec8ef4b))
* **uninstall:** find custom config dirs from the unit's --config ([d1c87e4](https://github.com/themadorg/madmail/commit/d1c87e4adb2c14bbed1c9059413174d9124cbaff)), [#220](https://github.com/themadorg/madmail/issues/220)
* **uninstall:** keep raw JSON paths and share the trust account list ([c76fa13](https://github.com/themadorg/madmail/commit/c76fa13812413c591b6e7e619e24a9a979904f37))
* **uninstall:** leave an untrusted path in place and go on ([298b9f8](https://github.com/themadorg/madmail/commit/298b9f86ae40c36183d865759e0c8365f1fac41c))
* **uninstall:** let config paths inside a state directory go with it ([768b898](https://github.com/themadorg/madmail/commit/768b89870e309c8277171bf09b247aa4aca541a5))
* **uninstall:** never remove shared directories named in a unit ([46856db](https://github.com/themadorg/madmail/commit/46856db87b13d313876f1e5ec76434f2e1708e08))
* **uninstall:** refuse group-writable files in the root-only check ([d21e671](https://github.com/themadorg/madmail/commit/d21e671823295b7d62af8bc25139af0ba78b66fb))

# [2.40.0](https://github.com/themadorg/madmail/compare/v2.39.2-unstable...v2.40.0-unstable) (2026-11-05)

### Features

* **federation:** add outbound transport allow/block ([f699b25](https://github.com/themadorg/madmail/commit/f699b2595ed8f6547072a6c25771d74302ee34f3)), [#57](https://github.com/themadorg/madmail/issues/57)
* **federation:** add per-domain transport overrides ([89343d2](https://github.com/themadorg/madmail/commit/89343d23e1291e928ec5951f195bcd86d06f8050)), [#57](https://github.com/themadorg/madmail/issues/57)
* **federation:** report outbound delivery failure to the sender ([9c0d94f](https://github.com/themadorg/madmail/commit/9c0d94fe2a116289c1a40bf7c031478af17e9bf1)), [#57](https://github.com/themadorg/madmail/issues/57)

### Bug Fixes

* **admin:** check the whole federation POST before saving any field ([579a9e8](https://github.com/themadorg/madmail/commit/579a9e830cc0e1d48864caf3feee2fdeab25d07a))
* **delivery:** keep the delivery report reason in CRLF lines ([0b252de](https://github.com/themadorg/madmail/commit/0b252ded87af8dc741c694d0ae153ad6f4f7d94a))
* **delivery:** keep the report boundary out of every part ([7582067](https://github.com/themadorg/madmail/commit/758206700dad85416ee1c7d936f2489cf8fc160c))
* **federation:** harden sender delivery reports and test queue wiring ([e50e076](https://github.com/themadorg/madmail/commit/e50e076d20ce8a053a98cd2dcd73332bf06740ec)), [#191](https://github.com/themadorg/madmail/issues/191)
* **federation:** lock and validate domain transport override writes ([851d485](https://github.com/themadorg/madmail/commit/851d485dd4015643f0e64ed416161645f7f18896)), [#189](https://github.com/themadorg/madmail/issues/189), [#188](https://github.com/themadorg/madmail/issues/188)
* **federation:** tighten outbound transport policy handling ([8456ce9](https://github.com/themadorg/madmail/commit/8456ce9f1ad845772941855674fe56af5c5b7013)), [#188](https://github.com/themadorg/madmail/issues/188), [#191](https://github.com/themadorg/madmail/issues/191)

# [2.39.2](https://github.com/themadorg/madmail/compare/v2.39.1-unstable...v2.39.2-unstable) (2026-11-05)

### Bug Fixes

* **imap:** keep UIDNEXT stable after messages are deleted ([05c120b](https://github.com/themadorg/madmail/commit/05c120b8f336413318bb4b9bef137482bda53148)), [#233](https://github.com/themadorg/madmail/issues/233)

# [2.39.1](https://github.com/themadorg/madmail/compare/v2.39.0-unstable...v2.39.1-unstable) (2026-11-04)

### Bug Fixes

* upgrade ctutils to 0.4.7 ([9fece62](https://github.com/themadorg/madmail/commit/9fece628d927889823ee9e7b0ff92c881ec5c849))
* **auth:** require open registration and JIT for password sign-up ([40be1af](https://github.com/themadorg/madmail/commit/40be1af8f3a3f2ce962e2d9dcd4cff16ca810929)), [#235](https://github.com/themadorg/madmail/issues/235)
* **auth:** share the sign-up gate and keep the page in step with it ([7b4f513](https://github.com/themadorg/madmail/commit/7b4f5138ae7ac7a90dd4911a0c6a22baceedeee7)), [#235](https://github.com/themadorg/madmail/issues/235)

# [2.39.0](https://github.com/themadorg/madmail/compare/v2.38.2-unstable...v2.39.0-unstable) (2026-11-04)

### Features

* **landing:** SEO, AEO and GEO overhaul for madmail.chat ([bdbf57b](https://github.com/themadorg/madmail/commit/bdbf57bae92d79dc8c688d221e638fc6754a7525))

### Bug Fixes

* **deps:** bump ctutils to 0.4.4 for RUSTSEC-2026-0385 ([6679a77](https://github.com/themadorg/madmail/commit/6679a7710d4a5a38205fcf0ac4f29a942a210883))
* **landing:** fail the build when a page crashes during prerender ([b63609a](https://github.com/themadorg/madmail/commit/b63609a1719ddb68940d98b520eb8f6c3d50b394))

# [2.38.2](https://github.com/themadorg/madmail/compare/v2.38.1-unstable...v2.38.2-unstable) (2026-10-21)

### Bug Fixes

* **db:** preserve PostgreSQL federation statistics across restarts ([86ea64a](https://github.com/themadorg/madmail/commit/86ea64a105b2ab3310d34f05f76fe3670d27e587))

# [2.38.1](https://github.com/themadorg/madmail/compare/v2.38.0-unstable...v2.38.1-unstable) (2026-10-21)

### Bug Fixes

* upgrade webpki crates flagged by cargo audit ([5e9842a](https://github.com/themadorg/madmail/commit/5e9842aa013249fb73dcf3a16291e9ed7f0f3e2c))

# [2.38.0](https://github.com/themadorg/madmail/compare/v2.37.0-unstable...v2.38.0-unstable) (2026-10-20)

### Features

* **transport:** add opt-in IMAP and SMTP WebSocket bridge ([50350e9](https://github.com/themadorg/madmail/commit/50350e9a324a904a365d5977318c8dad6579e7db)), [#224](https://github.com/themadorg/madmail/issues/224)

### Bug Fixes

* **transport:** harden WebSocket bridge lifecycle and auth limits ([44e74dd](https://github.com/themadorg/madmail/commit/44e74dd6ec0b95ef1cb35a015fba12726d17de84))

# [2.37.0](https://github.com/themadorg/madmail/compare/v2.36.0-unstable...v2.37.0-unstable) (2026-10-17)

### Features

* **release:** restore full prerelease coverage for ARM64, static legacy Linux, and Windows ([de0a701](https://github.com/themadorg/madmail/commit/de0a70160df3f6129101df9ffec535e2cc8dc283))

### Bug Fixes

* **ci:** build the static server package and expand the testing label ([e09c075](https://github.com/themadorg/madmail/commit/e09c075178f2081960bda8f828a2d4ce6d334106))
* **ci:** check out the selected commit before the local prepare action ([5583fc4](https://github.com/themadorg/madmail/commit/5583fc4af22e11f988181dc0e47b3a88fcce9706))
* **ci:** pass Inno silent switches as one raw command line ([1c98063](https://github.com/themadorg/madmail/commit/1c980634a54d8f9413c853c18eb4385a1ffa2f0d))
* **ci:** suppress the testing installer's refusal dialog ([5cd8f49](https://github.com/themadorg/madmail/commit/5cd8f49d230c2118e77287b77e5271d03cd519c5))

# [2.36.0](https://github.com/themadorg/madmail/compare/v2.35.2...v2.36.0-unstable) (2026-10-16)

### Features

* **ci:** add a standalone Conventional Commit release script ([1486d8e](https://github.com/themadorg/madmail/commit/1486d8e172a0a8529f1acf725543165192807959))
* **ci:** publish unsigned unstable builds separately from stable images ([d156152](https://github.com/themadorg/madmail/commit/d15615286820dfd307b30819803b35a5266159b7))

### Bug Fixes

* **ci:** build stable images from the Git tag ([d4ccfb2](https://github.com/themadorg/madmail/commit/d4ccfb20047b39991fa96b62c1f55f8378a5faf3))
* **ci:** package Windows installers with current tooling ([22ec595](https://github.com/themadorg/madmail/commit/22ec595704278eb5933c7d7ecdef3ca696ace5ab))
* **ci:** package stable Windows installers from the signed release binary ([44970a9](https://github.com/themadorg/madmail/commit/44970a9b5e8b2948689122e1099863ae52e8e42f))
* **ci:** package stable Windows installers without the smoke build ([1806eef](https://github.com/themadorg/madmail/commit/1806eefc68b74b675391c783b7f5053e99418f79))
* **ci:** publish unstable images only after the testing prerelease ([c1f927f](https://github.com/themadorg/madmail/commit/c1f927fc3adb315f1c2214645aabf0522397a2c5))
* **ci:** require the published Windows tray in stable installers ([9eed6cc](https://github.com/themadorg/madmail/commit/9eed6cc327fa51a86c48dd4e48a9b1d44203db3f))

## [2.35.2](https://github.com/themadorg/madmail/compare/v2.35.1...v2.35.2) (2026-10-15)


### Bug Fixes

* upgrade rustls to 0.23.46 ([480d400](https://github.com/themadorg/madmail/commit/480d4003daec5c95cb2fdde4a829fbae2a3e8cea))

## [2.35.1](https://github.com/themadorg/madmail/compare/v2.35.0...v2.35.1) (2026-10-14)


### Bug Fixes

* **deps:** resolve cargo audit vulnerabilities and bump to 2.35.1 ([4b7f79f](https://github.com/themadorg/madmail/commit/4b7f79fd7b1b4d98ccbf1b2370437595cf654084))

# [2.35.0](https://github.com/themadorg/madmail/compare/v2.34.0...v2.35.0) (2026-10-12)


### Bug Fixes

* **monitor:** preserve credentials and validate config literals ([cb557de](https://github.com/themadorg/madmail/commit/cb557de85761c86a2eff64b65395c70835bbd0b3))


### Features

* **monitor:** make metrics opt-in with authentication and listener controls ([6218769](https://github.com/themadorg/madmail/commit/6218769aacaf6e4d7097551ac91538889d1123c8))

# [2.34.0](https://github.com/themadorg/madmail/compare/v2.33.0...v2.34.0) (2026-10-11)


### Features

* **landing:** add a static blog ([7c6749e](https://github.com/themadorg/madmail/commit/7c6749e8d9a458165fb85efcf11d4bd51975b7f8))
* **landing:** add blog social previews and sharing options ([3b7957a](https://github.com/themadorg/madmail/commit/3b7957a75cb65f580ebb526be6d956c43c299d2a))
* **landing:** polish blog cards and add language navigation ([d7c3e2e](https://github.com/themadorg/madmail/commit/d7c3e2ed625fc153538f437e3f5f1051de839fd8))

# [2.33.0](https://github.com/themadorg/madmail/compare/v2.32.1...v2.33.0) (2026-10-10)


### Bug Fixes

* **domains:** preserve IPv6 accounts and sign all primary DNS domains ([0b7cae6](https://github.com/themadorg/madmail/commit/0b7cae667335c411964b8e10ba08b9ec45df559a))


### Features

* **config:** register accounts on multiple server domains ([cee814a](https://github.com/themadorg/madmail/commit/cee814ab1e0f6673b2e76aa3c4cbf33dbc83c5fc))

## [2.32.1](https://github.com/themadorg/madmail/compare/v2.32.0...v2.32.1) (2026-10-08)


### Bug Fixes

* **landing:** correct share icon sizing and button wrapping ([991fd75](https://github.com/themadorg/madmail/commit/991fd7573b5aa3195c5647e7cbdb2b0589559f82))

# [2.32.0](https://github.com/themadorg/madmail/compare/v2.31.3...v2.32.0) (2026-10-07)


### Bug Fixes

* **admin:** coalesce registration webhooks during concurrent imports ([5a404fe](https://github.com/themadorg/madmail/commit/5a404fead0db14bf94dd48669c39add4b2c41d56))


### Features

* **admin:** notify operators of registration and quota events ([bde37ae](https://github.com/themadorg/madmail/commit/bde37ae9afebd9e372e668c23c9bffe94d32473e))

## [2.31.3](https://github.com/themadorg/madmail/compare/v2.31.2...v2.31.3) (2026-10-07)


### Bug Fixes

* **landing:** constrain footer reveal and mobile asset controls ([228e232](https://github.com/themadorg/madmail/commit/228e232c4ba9385d40b4faa0bf36e5552a517923))

## [2.31.2](https://github.com/themadorg/madmail/compare/v2.31.1...v2.31.2) (2026-10-07)


### Bug Fixes

* **landing:** compact release assets and layout on phones ([af6070d](https://github.com/themadorg/madmail/commit/af6070d584e4487b8b173d78fb55d0185b6b4303))

## [2.31.1](https://github.com/themadorg/madmail/compare/v2.31.0...v2.31.1) (2026-10-07)


### Bug Fixes

* **landing:** remove focus button from page actions ([b79ef7a](https://github.com/themadorg/madmail/commit/b79ef7a7692afbe57736a0a421050bdf5b36c948))

# [2.31.0](https://github.com/themadorg/madmail/compare/v2.30.5...v2.31.0) (2026-10-07)


### Features

* **landing:** improve documentation navigation and static releases ([e83ccaf](https://github.com/themadorg/madmail/commit/e83ccaf3f9fdffc593fc1bcd1a4d14e0080c8c6d))

## [2.30.5](https://github.com/themadorg/madmail/compare/v2.30.4...v2.30.5) (2026-10-06)


### Bug Fixes

* **deps:** declare Hickory resolver 0.26.2 in delivery ([f60ea11](https://github.com/themadorg/madmail/commit/f60ea11b8e89cad635af0f172be3ee7d9e37aa9f))

## [2.30.4](https://github.com/themadorg/madmail/compare/v2.30.3...v2.30.4) (2026-10-06)


### Bug Fixes

* **deps:** align Hickory companion crates with resolver 0.26.2 ([3d3daf6](https://github.com/themadorg/madmail/commit/3d3daf6c4dbd5b78103018731c3b684f2026ae72))
* **deps:** update Hickory resolver and companion crates ([#179](https://github.com/themadorg/madmail/issues/179)) ([606dae9](https://github.com/themadorg/madmail/commit/606dae925f689ebcbf6c3786aaf0bb0fc25088b4))

## [2.30.3](https://github.com/themadorg/madmail/compare/v2.30.2...v2.30.3) (2026-10-06)


### Bug Fixes

* tidy README spacing ([51e7204](https://github.com/themadorg/madmail/commit/51e72049851c9655fd7d34b9917895ea1a12bc68))

## [2.30.2](https://github.com/themadorg/madmail/compare/v2.30.1...v2.30.2) (2026-10-05)


### Bug Fixes

* **accounts:** make CLI-created accounts usable from Delta Chat ([#156](https://github.com/themadorg/madmail/issues/156)) ([bc3016c](https://github.com/themadorg/madmail/commit/bc3016c3c900d6bf8e6967e710357640051bc694))
* **upgrade:** retry binary preflight on ETXTBSY ([6e450e3](https://github.com/themadorg/madmail/commit/6e450e39d9683a70c34e564a5a8545d04ad27af3))

## [2.30.1](https://github.com/themadorg/madmail/compare/v2.30.0...v2.30.1) (2026-09-28)


### Bug Fixes

* **auth:** let existing accounts on secondary local domains log in ([1a3e7bb](https://github.com/themadorg/madmail/commit/1a3e7bbb99d4d66462bc00dade7f4caba7b00d5e))

# [2.30.0](https://github.com/themadorg/madmail/compare/v2.29.1...v2.30.0) (2026-09-24)


### Bug Fixes

* **federation:** drop the unreachable SMTP-over-443 delivery retry ([39a6cec](https://github.com/themadorg/madmail/commit/39a6cec59075a78c19d069005a733925ffdec3a5))
* **security:** advertise strict ALPN on the dedicated mail TLS ports ([8b711c1](https://github.com/themadorg/madmail/commit/8b711c18109309b857c47331a393f35c641a5eea))


### Features

* **admin:** toggle mail on the shared HTTPS port without a restart ([155efbf](https://github.com/themadorg/madmail/commit/155efbfe6c0707d82920e6a9d9b78c48dba7fa54)), closes [#170](https://github.com/themadorg/madmail/issues/170)
* **cli:** alias `madmail alpn` to `madmail shared-port` ([4fe1be0](https://github.com/themadorg/madmail/commit/4fe1be0b8561304ebb87b9af3a25f2e0c7d5381f))
* **listeners:** identify shared-port mail by hostname and first bytes ([93d7f65](https://github.com/themadorg/madmail/commit/93d7f657099ebb694cb4ad8f04d568d6de2cd075))
* **listeners:** serve IMAP and submission on the HTTPS port via ALPN ([9181ea4](https://github.com/themadorg/madmail/commit/9181ea4ad5d69ab2a08a07265cbbf9fd4a98b381))

## [2.29.1](https://github.com/themadorg/madmail/compare/v2.29.0...v2.29.1) (2026-09-22)


### Bug Fixes

* **deps:** bump rustls to 0.23.45 for RUSTSEC-2026-0285 ([16c45f5](https://github.com/themadorg/madmail/commit/16c45f5a4e2af99413eab9865816cb6e1d58fbfc))

# [2.29.0](https://github.com/themadorg/madmail/compare/v2.28.0...v2.29.0) (2026-09-15)


### Bug Fixes

* **cli:** enable the openmetrics endpoint in the installer ([a099384](https://github.com/themadorg/madmail/commit/a099384c7bfcc736d9c561503a5284a767a9ce35))


### Features

* **cli:** add `madmail monitor` for live connection and throughput stats ([75acc67](https://github.com/themadorg/madmail/commit/75acc67de10d1a03e0137e26f5cf68924e9d8fc2)), closes [#19](https://github.com/themadorg/madmail/issues/19)

# [2.28.0](https://github.com/themadorg/madmail/compare/v2.27.0...v2.28.0) (2026-09-15)


### Features

* **metrics:** track concurrent IMAP and SMTP connections ([60aed77](https://github.com/themadorg/madmail/commit/60aed775fa8504052162907cd86a6902d65aa531)), closes [#19](https://github.com/themadorg/madmail/issues/19) [#19](https://github.com/themadorg/madmail/issues/19)

# [2.27.0](https://github.com/themadorg/madmail/compare/v2.26.0...v2.27.0) (2026-09-12)


### Features

* madmail db sqlite-to-postgres ([#160](https://github.com/themadorg/madmail/issues/160)) ([e3cc11e](https://github.com/themadorg/madmail/commit/e3cc11e8fc32af9f57f3dae7ba0956b690043e5f))

# [2.26.0](https://github.com/themadorg/madmail/compare/v2.25.0...v2.26.0) (2026-08-25)


### Features

* **tls:** load SEC1 EC keys and report certificate algorithm ([488e9f6](https://github.com/themadorg/madmail/commit/488e9f6940b809212ec0538450688b9c0b6a0405)), closes [PKCS#8](https://github.com/PKCS/issues/8) [PKCS#1](https://github.com/PKCS/issues/1)

# [2.25.0](https://github.com/themadorg/madmail/compare/v2.24.1...v2.25.0) (2026-08-25)


### Bug Fixes

* **dkim:** bump hickory-resolver and address PR review ([26ac68f](https://github.com/themadorg/madmail/commit/26ac68f0772639b6010f43e7e207a29245aac9f6))
* **lint:** drop broken rustdoc link in AuthCache ([ece43a9](https://github.com/themadorg/madmail/commit/ece43a9927be779bafad48f989ef6fe448b221fd))
* **test:** use per-dir mtimes in maildir listing cache tests ([4d5bf24](https://github.com/themadorg/madmail/commit/4d5bf24c67c76cd8a99abc963f15f8271f0b2eb4))


### Features

* **dkim:** enhance DKIM functionality with check and status commands ([f24c897](https://github.com/themadorg/madmail/commit/f24c897217af8fa0bf78495049d0e89b5fb98cf9))

## [2.24.1](https://github.com/themadorg/madmail/compare/v2.24.0...v2.24.1) (2026-08-25)


### Bug Fixes

* support fetching legacy RFC822 items ([5aa0638](https://github.com/themadorg/madmail/commit/5aa0638e68738994b421d32f472095531b15356d))

# [2.24.0](https://github.com/themadorg/madmail/compare/v2.23.4...v2.24.0) (2026-08-19)


### Bug Fixes

* **federation:** DKIM-sign outbound /mxdeliv and SMTP fallback ([4c6e456](https://github.com/themadorg/madmail/commit/4c6e45600baf4ccf75eb4c5d887cb31af574281f)), closes [#146](https://github.com/themadorg/madmail/issues/146)


### Features

* **cli:** add madmail dkim show for the publishable TXT ([61e4015](https://github.com/themadorg/madmail/commit/61e40150e1711fe81f5773c88ee56cf4dbc12d68))

## [2.23.4](https://github.com/themadorg/madmail/compare/v2.23.3...v2.23.4) (2026-08-18)


### Bug Fixes

* **federation:** address review on host:port, normalize reuse, tests ([5694357](https://github.com/themadorg/madmail/commit/569435702e7154b1fc248b7f519b37522a2feedb))
* **federation:** normalize IP addresses on mxdeliv and preserve host:port in endpoint-cache ([ad39af7](https://github.com/themadorg/madmail/commit/ad39af74dc4b383b3de30127d1256112483634bc))

## [2.23.3](https://github.com/themadorg/madmail/compare/v2.23.2...v2.23.3) (2026-08-17)


### Bug Fixes

* **upgrade:** restore 0755 when old update leaves the live binary 0700 ([5c724bd](https://github.com/themadorg/madmail/commit/5c724bdb86a2a9691abc512ed082059e863516c4)), closes [#147](https://github.com/themadorg/madmail/issues/147) [#147](https://github.com/themadorg/madmail/issues/147)

## [2.23.2](https://github.com/themadorg/madmail/compare/v2.23.1...v2.23.2) (2026-08-14)


### Bug Fixes

* **install:** prefer public IPv4 when auto-detecting public_ip ([#132](https://github.com/themadorg/madmail/issues/132)) ([af4359c](https://github.com/themadorg/madmail/commit/af4359cee848bedb5b132db1705e7ee66434cfb1))

## [2.23.1](https://github.com/themadorg/madmail/compare/v2.23.0...v2.23.1) (2026-08-14)


### Bug Fixes

* **storage:** prevent sticky incomplete maildir list after concurrent delivery ([9b384d1](https://github.com/themadorg/madmail/commit/9b384d19aeffba656736bbb0a0372868eb88e210)), closes [#115](https://github.com/themadorg/madmail/issues/115)

# [2.23.0](https://github.com/themadorg/madmail/compare/v2.22.0...v2.23.0) (2026-08-07)


### Features

* **cli:** add madmail iroh status/install/enable/disable ([#140](https://github.com/themadorg/madmail/issues/140)) ([749a8d5](https://github.com/themadorg/madmail/commit/749a8d52722d9603ec6e9c09849cc85f4bc22f5a))

# [2.22.0](https://github.com/themadorg/madmail/compare/v2.21.0...v2.22.0) (2026-08-07)


### Bug Fixes

* **versions:** avoid clobbering archived binaries on upgrade ([09ce140](https://github.com/themadorg/madmail/commit/09ce14050e43101ad4cb6e73e609bf08df09f8a3))
* **versions:** use Installed preflight mode and tighten remove/set_active ([e7704c5](https://github.com/themadorg/madmail/commit/e7704c589c298032f466f34f488dec38a7befcde)), closes [#136](https://github.com/themadorg/madmail/issues/136)


### Features

* **versions:** add version manager, update latest, and CLI ([93ffb8b](https://github.com/themadorg/madmail/commit/93ffb8b762fc9391639afe8caedc1ba1fde1de8c))

# [2.21.0](https://github.com/themadorg/madmail/compare/v2.20.2...v2.21.0) (2026-08-07)


### Features

* **imap/smtp:** reduce pre-auth fingerprinting ([#120](https://github.com/themadorg/madmail/issues/120)) ([9e614ea](https://github.com/themadorg/madmail/commit/9e614ea3d99736055c9d536974a6152168d836e0))

## [2.20.2](https://github.com/themadorg/madmail/compare/v2.20.1...v2.20.2) (2026-08-05)


### Bug Fixes

* **tls:** accept PEM paths that are symlinks ([#133](https://github.com/themadorg/madmail/issues/133)) ([c377cb7](https://github.com/themadorg/madmail/commit/c377cb7d55f843c5c53d6028fd71e7f64fdbf492))

## [2.20.1](https://github.com/themadorg/madmail/compare/v2.20.0...v2.20.1) (2026-08-03)


### Bug Fixes

* **upgrade:** keep installed binary world-executable (0755) ([def1766](https://github.com/themadorg/madmail/commit/def176607af7137572c8f1fe384ec729af3862e6)), closes [#131](https://github.com/themadorg/madmail/issues/131)

# [2.20.0](https://github.com/themadorg/madmail/compare/v2.19.1...v2.20.0) (2026-07-31)


### Features

* **cli:** implement madmail queue for outbound remote_queue ([8ffdbf3](https://github.com/themadorg/madmail/commit/8ffdbf3560c51dabb330668e3acf0f8c2f6c04ad))

## [2.19.1](https://github.com/themadorg/madmail/compare/v2.19.0...v2.19.1) (2026-07-31)


### Bug Fixes

* bind SMTP MAIL FROM to authenticated identity ([6d52d03](https://github.com/themadorg/madmail/commit/6d52d03ec59e11c24410e56a44d7323c3ac88af8))
* **smtp:** use UnauthorizedSender error for F-003 DATA mapping ([95687fe](https://github.com/themadorg/madmail/commit/95687fe895e79a684d10822f56e0f31e47d2279c))

# [2.19.0](https://github.com/themadorg/madmail/compare/v2.18.4...v2.19.0) (2026-07-31)


### Bug Fixes

* **smtp:** close inbound open-relay by default ([04183f9](https://github.com/themadorg/madmail/commit/04183f9ac870c6712d06e30f232dcf187d69f63b))


### Features

* **cli:** add openrelay status/enable/disable ([79b095d](https://github.com/themadorg/madmail/commit/79b095d5ffb6577c9f66a7d75151ffa14cd660e7))

## [2.18.4](https://github.com/themadorg/madmail/compare/v2.18.3...v2.18.4) (2026-07-29)


### Bug Fixes

* **make:** drop dead context/relay-ping hooks so clean works ([#123](https://github.com/themadorg/madmail/issues/123)) ([472cb2a](https://github.com/themadorg/madmail/commit/472cb2aa734c690403fb0639b39a50e82c79459a)), closes [#122](https://github.com/themadorg/madmail/issues/122)

## [2.18.3](https://github.com/themadorg/madmail/compare/v2.18.2...v2.18.3) (2026-07-29)


### Bug Fixes

* **cli:** preflight and rollback madmail update on ABI mismatch ([#119](https://github.com/themadorg/madmail/issues/119)) ([a057319](https://github.com/themadorg/madmail/commit/a057319db507662c942449307aa59119f031e03b))

## [2.18.2](https://github.com/themadorg/madmail/compare/v2.18.1...v2.18.2) (2026-07-24)


### Bug Fixes

* **ci:** sync madmail-tray version in Cargo.lock on release ([8c8ec40](https://github.com/themadorg/madmail/commit/8c8ec405c8e2ff1509bd2f423298ea212668ebdf))

## [2.18.1](https://github.com/themadorg/madmail/compare/v2.18.0...v2.18.1) (2026-07-24)


### Bug Fixes

* **www:** migrate legacy /qr and warn on literal template braces ([#100](https://github.com/themadorg/madmail/issues/100)) ([676bc4d](https://github.com/themadorg/madmail/commit/676bc4da6cf73e429623b361178daa1c71981645)), closes [#96](https://github.com/themadorg/madmail/issues/96)

# [2.18.0](https://github.com/themadorg/madmail/compare/v2.17.3...v2.18.0) (2026-07-24)


### Features

* **windows:** installer stack (paths, service, firewall, tray, Inno, CI) ([#112](https://github.com/themadorg/madmail/issues/112)) ([79ed100](https://github.com/themadorg/madmail/commit/79ed100e90a07b601519e99fc9f50901b915c0b5)), closes [#99](https://github.com/themadorg/madmail/issues/99)

## [2.17.3](https://github.com/themadorg/madmail/compare/v2.17.2...v2.17.3) (2026-07-21)


### Bug Fixes

* **db:** decode blocked_at safely on Postgres ([#98](https://github.com/themadorg/madmail/issues/98)) ([03274c2](https://github.com/themadorg/madmail/commit/03274c2e7740414afad0bc7234231f9b8b047887)), closes [#97](https://github.com/themadorg/madmail/issues/97)

## [2.17.2](https://github.com/themadorg/madmail/compare/v2.17.1...v2.17.2) (2026-07-21)


### Bug Fixes

* **www:** post contact share form as urlencoded ([2ffc950](https://github.com/themadorg/madmail/commit/2ffc950832695523c94c8e5d9eda933a859a90e9)), closes [#94](https://github.com/themadorg/madmail/issues/94)

## [2.17.1](https://github.com/themadorg/madmail/compare/v2.17.0...v2.17.1) (2026-07-20)


### Bug Fixes

* **delivery:** rollback partial federated group queue writes ([4fe7c58](https://github.com/themadorg/madmail/commit/4fe7c582a0710c8c6f8a8f87c937ad2a15647085))


### Performance Improvements

* **delivery:** parallelize federated group fan-out ([bed3207](https://github.com/themadorg/madmail/commit/bed3207ccd068f6f4ae149dad2fd0906bf255cda))
* **delivery:** write federated group body once and hard-link per recipient ([1aad99b](https://github.com/themadorg/madmail/commit/1aad99b5065b676d90d9df547bddc3318ee182cb))

# [2.17.0](https://github.com/themadorg/madmail/compare/v2.16.2...v2.17.0) (2026-07-19)


### Bug Fixes

* **upgrade:** extract only madmail from tar.gz into traditional path ([20ed7e1](https://github.com/themadorg/madmail/commit/20ed7e1e37f0a66f73b3a31d39b84982ed3fa93f))
* **upgrade:** harden temp files and tar member path checks ([a822208](https://github.com/themadorg/madmail/commit/a8222086694a8623897fcf253f6686f95fe4d0b2))


### Features

* **upgrade:** support .tar.gz release archives in update/upgrade ([4af64c0](https://github.com/themadorg/madmail/commit/4af64c0640aec0918ca265a3950a5ec863c41e1e)), closes [#46](https://github.com/themadorg/madmail/issues/46)
* **upgrade:** verify TLS by default; --accept-unsafe or interactive y/N ([e54720e](https://github.com/themadorg/madmail/commit/e54720ecde2b5d6c9bbae14af627bac1efe099a8))

## [2.16.2](https://github.com/themadorg/madmail/compare/v2.16.1...v2.16.2) (2026-07-18)


### Bug Fixes

* **www:** correct UTF-8 corruption in Go-template-to-Minijinja conversion ([1bf1759](https://github.com/themadorg/madmail/commit/1bf17598f052cf2d8218260528f3c8150ae38a05))

## [2.16.1](https://github.com/themadorg/madmail/compare/v2.16.0...v2.16.1) (2026-07-16)


### Bug Fixes

* **webimap:** ship multi-mailbox search/create via green CI ([5a31600](https://github.com/themadorg/madmail/commit/5a316002f6d8e81937fba6dea1993f512229fbe6))

# [2.16.0](https://github.com/themadorg/madmail/compare/v2.15.0...v2.16.0) (2026-07-15)


### Bug Fixes

* **www:** convert Go if-not template actions for custom www_dir ([93d350d](https://github.com/themadorg/madmail/commit/93d350d074e6437bc3af584486ef935043736e3d))
* **www:** silence clippy on html-migrate walk/tests ([57a6301](https://github.com/themadorg/madmail/commit/57a63014e828ad4667385234cb487e159a41212d))


### Features

* **www:** migrate custom Go templates on update ([c857e23](https://github.com/themadorg/madmail/commit/c857e2380ccbdac046bf3459e8f4688e5a9e3142))

# [2.15.0](https://github.com/themadorg/madmail/compare/v2.14.0...v2.15.0) (2026-07-15)


### Features

* **logging:** flexible bool flags and maddy-compatible log destinations ([4c45778](https://github.com/themadorg/madmail/commit/4c45778ea6982013ea469e1370347b6dafd184f7))

# [2.14.0](https://github.com/themadorg/madmail/compare/v2.13.5...v2.14.0) (2026-07-13)


### Features

* **webimap:** implement multi-mailbox WS actions for madcore parity ([bc58b0c](https://github.com/themadorg/madmail/commit/bc58b0c63f2c4611c3077edff2fedad6adbc4dd2))

## [2.13.5](https://github.com/themadorg/madmail/compare/v2.13.4...v2.13.5) (2026-07-12)


### Bug Fixes

* resolve the webimap federation issue ([be1f1ff](https://github.com/themadorg/madmail/commit/be1f1fff82ff505a3ccd88615ecc29b84a0adebb))

## [2.13.4](https://github.com/themadorg/madmail/compare/v2.13.3...v2.13.4) (2026-07-12)


### Bug Fixes

* cors issue fix for the /new also ([897a7fb](https://github.com/themadorg/madmail/commit/897a7fb47385bdb3e695af9bce604e3800f5c768))

## [2.13.3](https://github.com/themadorg/madmail/compare/v2.13.2...v2.13.3) (2026-07-12)


### Bug Fixes

* **db:** add unique indexes on legacy schema ensure path ([f00fdaf](https://github.com/themadorg/madmail/commit/f00fdaf740fa0d5003c9768323d3e03bad4e23b8)), closes [#83](https://github.com/themadorg/madmail/issues/83) [#81](https://github.com/themadorg/madmail/issues/81) [#80](https://github.com/themadorg/madmail/issues/80) [#67](https://github.com/themadorg/madmail/issues/67)

## [2.13.2](https://github.com/themadorg/madmail/compare/v2.13.1...v2.13.2) (2026-07-11)


### Bug Fixes

* **db:** ensure tables on Go Madmail upgrade without bare sqlx migrate ([75e9051](https://github.com/themadorg/madmail/commit/75e9051a62daf473bc8696942cf4aa6d160eaf8d)), closes [#67](https://github.com/themadorg/madmail/issues/67) [#80](https://github.com/themadorg/madmail/issues/80) [#67](https://github.com/themadorg/madmail/issues/67)

## [2.13.1](https://github.com/themadorg/madmail/compare/v2.13.0...v2.13.1) (2026-07-09)


### Bug Fixes

* deliver /mxdeliv federation mail to all X-Mail-To recipients ([64c50ea](https://github.com/themadorg/madmail/commit/64c50ea586e66744565640b80d4c9afe38bb3845))

# [2.13.0](https://github.com/themadorg/madmail/compare/v2.12.0...v2.13.0) (2026-07-08)


### Features

* reflect request Origin for WebIMAP/WebSMTP browser access ([ae009a3](https://github.com/themadorg/madmail/commit/ae009a3c4feed5d52c0e0aa6dd53bb4ca402ad3e))

# [2.12.0](https://github.com/themadorg/madmail/compare/v2.11.2...v2.12.0) (2026-07-08)


### Bug Fixes

* **contact-sharing:** implement contact sharing functionality ([aa27055](https://github.com/themadorg/madmail/commit/aa27055434d2644d320983b38622eb461438e6d4))


### Features

* add cors handeling ([1b57402](https://github.com/themadorg/madmail/commit/1b574026c26f2d5ec914fe30bced46bca9c37ebd))

## [2.11.2](https://github.com/themadorg/madmail/compare/v2.11.1...v2.11.2) (2026-07-07)


### Bug Fixes

* **storage:** avoid maildir list-cache deadlock under concurrent access ([4e28790](https://github.com/themadorg/madmail/commit/4e2879052b42e29b2bda59396d276fee4b5548c3))

## [2.11.1](https://github.com/themadorg/madmail/compare/v2.11.0...v2.11.1) (2026-06-17)


### Bug Fixes

* Enhance Makefile and code formatting across multiple files ([96abc2d](https://github.com/themadorg/madmail/commit/96abc2db38e6b6a6248c8826791d0890f196d808))

# [2.11.0](https://github.com/themadorg/madmail/compare/v2.10.0...v2.11.0) (2026-06-17)


### Features

* **auth:** implement SHA256 password hashing and upgrade mechanism ([3304b2e](https://github.com/themadorg/madmail/commit/3304b2eccb1828d5317fc5bc73ea67589bad718a))

# [2.10.0](https://github.com/themadorg/madmail/compare/v2.9.0...v2.10.0) (2026-06-17)


### Features

* add Shadowsocks proxy support and enhance TURN server configuration ([6037c72](https://github.com/themadorg/madmail/commit/6037c72975330bf7dc8ae6801fde7dceb4596f5a))

# [2.9.0](https://github.com/themadorg/madmail/compare/v2.8.2...v2.9.0) (2026-06-15)


### Bug Fixes

* add support for Iroh relay configuration ([960d6bb](https://github.com/themadorg/madmail/commit/960d6bb5ebea3f267379f0db685eb9f482fb316b))


### Features

* implement federation size management in the admin interface ([a184cec](https://github.com/themadorg/madmail/commit/a184cec39e911f01411fd17bded43a26fbc2fab5))

## [2.8.2](https://github.com/themadorg/madmail/compare/v2.8.1...v2.8.2) (2026-06-13)


### Bug Fixes

* remove memory leak probe test ([b3fee06](https://github.com/themadorg/madmail/commit/b3fee064d060878877733b9bb1f0b91a75ac1e66))

## [2.8.1](https://github.com/themadorg/madmail/compare/v2.8.0...v2.8.1) (2026-06-12)


### Bug Fixes

* rename project from chatmail-rs to madmail-v2 ([ab647de](https://github.com/themadorg/madmail/commit/ab647dee344a42748c5d8da25aee6a12d338e91b))
* **storage:** add coordinator count for Never-mode delivery batcher ([b38d087](https://github.com/themadorg/madmail/commit/b38d087f15e97e2bee7218bc8e9303f089dbdab4))

# [2.8.0](https://github.com/themadorg/madmail/compare/v2.7.0...v2.8.0) (2026-06-11)


### Features

* **landing:** add scripts for documentation generation and font synchronization ([9fb8d3d](https://github.com/themadorg/madmail/commit/9fb8d3da70aae4487f67ff798e2017dde9e39034))

# [2.7.0](https://github.com/themadorg/madmail/compare/v2.6.0...v2.7.0) (2026-06-11)


### Features

* **landing:** add build and deployment support for static SvelteKit site ([d7217c0](https://github.com/themadorg/madmail/commit/d7217c0e6b6dffd2ae2b936eab61219865c12a44))

# [2.6.0](https://github.com/themadorg/madmail/compare/v2.5.0...v2.6.0) (2026-06-11)


### Features

* **cli:** enhance command-line interface and configuration handling ([2a51a79](https://github.com/themadorg/madmail/commit/2a51a796e6adaf86a79c5f86dbf453180f35f441))

# [2.5.0](https://github.com/themadorg/madmail/compare/v2.4.1...v2.5.0) (2026-06-11)


### Bug Fixes

* **install:** enhance configuration handling and systemd integration ([2588673](https://github.com/themadorg/madmail/commit/25886730908a715f1746ebccd25681df4c82c7e6))


### Features

* **cli:** enhance command-line interface with new features and improvements ([bbd84b8](https://github.com/themadorg/madmail/commit/bbd84b810c96acfa9a2355a7ac02a4e5190900db))

## [2.4.1](https://github.com/themadorg/madmail/compare/v2.4.0...v2.4.1) (2026-06-10)


### Bug Fixes

* **deps:** update dependencies in Cargo.lock and Cargo.toml ([a984ddc](https://github.com/themadorg/madmail/commit/a984ddc10dbfbc27485f6810cff9cc6eae50387f))

# [2.4.0](https://github.com/themadorg/madmail/compare/v2.3.1...v2.4.0) (2026-06-10)


### Features

* **certificates:** implement in-process Let's Encrypt certificate renewal for autocert mode ([fe39ef4](https://github.com/themadorg/madmail/commit/fe39ef403bcbd73012ef49f3e4f3355061fc84ea))
* **ci:** add Docker build and push workflow ([1e531d5](https://github.com/themadorg/madmail/commit/1e531d569508ec9ac045f9d46e278a0362193b18))
* **push:** implement Delta Chat push notifications support ([5f267f5](https://github.com/themadorg/madmail/commit/5f267f568d5e9a5e12a5fe98881377b508b516cf))
* **reload:** implement reload functionality for HTTP routes and server management ([87c0dda](https://github.com/themadorg/madmail/commit/87c0dda2d510d8fe77b0fcf21914b038c57fa036))

## [2.3.1](https://github.com/themadorg/madmail/compare/v2.3.0...v2.3.1) (2026-06-10)


### Bug Fixes

* rename chatmail to madmail across the codebase ([53944b9](https://github.com/themadorg/madmail/commit/53944b9d16cd31ee04af30f3b24899d0ae016c15))

# [2.3.0](https://github.com/themadorg/madmail/compare/v2.2.2...v2.3.0) (2026-06-09)


### Features

* **chatmail:** add CPU profiling support and storage policy configuration ([343aa31](https://github.com/themadorg/madmail/commit/343aa314edf2f4db3baeb37e9e46c4b8bc9753aa))

## [2.2.2](https://github.com/themadorg/madmail/compare/v2.2.1...v2.2.2) (2026-05-30)


### Bug Fixes

* **ci:** Correct Cargo.lock version extraction in release verify step ([7a9a0ce](https://github.com/themadorg/madmail/commit/7a9a0cefb1255acc1ac2d8c97e75fa4802611803))

## [2.2.1](https://github.com/themadorg/madmail/compare/v2.2.0...v2.2.1) (2026-05-30)


### Bug Fixes

* **release:** Bump chatmail version to 9.9.9 in Cargo.lock ([6206e04](https://github.com/themadorg/madmail/commit/6206e04ddfdc28f87e77b0422bbc0ad87eb0a372))

# [2.2.0](https://github.com/themadorg/madmail/compare/v2.1.0...v2.2.0) (2026-05-30)


### Features

* **release:** Integrate semantic-release for automated versioning and GitHub releases ([2925c76](https://github.com/themadorg/madmail/commit/2925c765a0560fec5934aef418fa99f1cf52a156))
