<script>
	import { onMount, untrack, tick, setContext } from 'svelte';
	import { afterNavigate, goto, onNavigate } from '$app/navigation';
	import { browser } from '$app/environment';
	import { page } from '$app/state';
	import { createSiteLanguage, languageContext } from '$lib/siteLanguage.svelte.js';
	import { languageFromPath, stripLanguagePrefix } from '$lib/localization.js';
	import CommandPalette from '$lib/components/CommandPalette.svelte';
	import DocTreeModal from '$lib/components/DocTreeModal.svelte';
	import SiteMeta from '$lib/components/SiteMeta.svelte';
	import { docTreeModal } from '$lib/docTreeModal.svelte.js';
	import { homePath, langDir } from '$lib/i18n/index.js';
	import { loadPreference, savePreference } from '$lib/locale.svelte.js';
	import madmailLogoUrl from '$lib/logoUrl.js';
	import { madMode } from '$lib/madMode.svelte.js';
	import { theme, watchSystemTheme } from '$lib/theme.svelte.js';
	import '$lib/styles/global.css';
	import { airmailContext, restoreAirmailUrl, wantsAirmail } from '$lib/homeTemplate.js';
	import { localizeSiteLinks } from '$lib/localizeSiteLinks.js';

	let { children } = $props();
	const scope = createSiteLanguage(languageFromPath(page.url.pathname));
	setContext(languageContext, scope);
	const { siteLanguage, setSiteLanguage, localize, t } = scope;
	const pathname = $derived(stripLanguagePrefix(page.url.pathname));
	const preview = $derived(browser && wantsAirmail(page.url.searchParams));
	/** @type {typeof import('$lib/airmailTemplate.js') | undefined} */
	let airmail = $state();
	setContext(airmailContext, { get current() { return preview ? airmail : undefined; } });

	afterNavigate(({ to }) => {
		const url = to?.url;
		if (!url) return;
		const restored = restoreAirmailUrl(url, window);
		if (!restored) return;

		// Wait for the current navigation to finish before normalizing its URL.
		queueMicrotask(() => {
			if (window.location.href !== url.href) return;
			void goto(restored, { replaceState: true, noScroll: true, keepFocus: true });
		});
	});

	$effect(() => {
		if (!preview) return;
		let cancelled = false;
		import('$lib/airmailTemplate.js').then((template) => {
			if (!cancelled) airmail = template;
		}).catch((error) => {
			if (!cancelled) console.error('Unable to load Airmail styles', error);
		});
		return () => { cancelled = true; };
	});

	$effect(() => {
		if (!preview || !airmail) return;
		document.documentElement.setAttribute('data-airmail', '');
		return () => document.documentElement.removeAttribute('data-airmail');
	});

	onMount(watchSystemTheme);
	onMount(loadPreference);

	/* Keep <html lang/dir> right across client navigation; hooks.server.js sets it for prerendered HTML. */
	$effect(() => {
		if (!browser) return;
		const lang = page.data?.lang ?? 'en';
		document.documentElement.lang = lang;
		document.documentElement.dir = langDir(lang);
		/* Opening a home edition is a language choice: docs and releases chrome follow it. */
		if (page.data?.lang && page.url.pathname === homePath(page.data.lang)) {
			untrack(() => savePreference(page.data.lang));
		}
	});
	/* The /fa edition (docs, blog, releases, phone) also has localized links and generated labels. */
	$effect(() => {
		const language = languageFromPath(page.url.pathname);
		untrack(() => setSiteLanguage(language));
	});
	$effect(() => {
		if (!browser) return;
		page.url.pathname;
		siteLanguage.code;
		queueMicrotask(() => {
			for (const [selector, message] of [['.code-copy', 'Copy code'], ['.code-edit', 'Edit code'], ['.code-undo', 'Undo changes']]) {
				document.querySelectorAll(selector).forEach((button) => button.setAttribute('aria-label', t(message)));
			}
			document.querySelectorAll('.heading-link').forEach((link) => {
				const heading = link.closest('.heading-wrap')?.querySelector('h1,h2,h3,h4,h5,h6');
				link.setAttribute('aria-label', `${t('Copy link to')} ${heading?.textContent ?? ''}`);
			});
		});
	});

	$effect(() => {
		if (!browser) return;
		document.documentElement.classList.toggle('docs-theme', /^\/(docs|releases|blog)(\/|$)/.test(pathname));
	});

	let activeTransition;
	if (browser) {
		onNavigate((navigation) => {
			activeTransition?.skipTransition();
			if (!document.startViewTransition) return;
			if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;

			const fromDocs = stripLanguagePrefix(navigation.from?.url.pathname ?? '').startsWith('/docs');
			const toDocs = stripLanguagePrefix(navigation.to?.url.pathname ?? '').startsWith('/docs');
			if (fromDocs && toDocs) return;

			return new Promise((resolve) => {
				activeTransition = document.startViewTransition(async () => {
					resolve();
					await navigation.complete;
					await tick();
				});
				activeTransition.ready.catch(() => resolve());
			});
		});
	}

	$effect(() => {
		if (!browser) return;

		document.documentElement.dataset.theme = theme.light ? 'light' : 'dark';
		if (theme.light) {
			document.documentElement.dataset.light = '';
		} else {
			delete document.documentElement.dataset.light;
		}
	});

	$effect(() => {
		if (!browser) return;

		if (madMode.active) {
			document.documentElement.dataset.mad = '';
		} else {
			delete document.documentElement.dataset.mad;
		}
	});

	$effect(() => {
		if (!browser) return;
		document.documentElement.style.setProperty('--doc-sidebar-width', `${docTreeModal.width}px`);
	});

	let wasOnDocs = false;
	$effect(() => {
		if (!browser) return;
		const onDocs = pathname === '/docs' || pathname.startsWith('/docs/');
		untrack(() => {
			if (onDocs && !wasOnDocs && window.matchMedia('(min-width: 1024px)').matches) {
				docTreeModal.open = true;
				docTreeModal.docked = true;
			}
			wasOnDocs = onDocs;
		});
	});

	$effect(() => {
		if (!browser) return;

		const onDocs = pathname.startsWith('/docs');
		const dockedOpen = onDocs && page.url.searchParams.get('focus') !== 'true' && docTreeModal.open && docTreeModal.docked;

		document.documentElement.classList.toggle('doc-tree-docked', dockedOpen);

		if (docTreeModal.open && !onDocs) {
			docTreeModal.open = false;
		}
	});
</script>

<SiteMeta />

<svelte:head>
	<link rel="preload" href={madmailLogoUrl} as="image" type="image/png" fetchpriority="high" />
	<link rel="icon" href="/favicon.ico" sizes="any" />
	<link rel="icon" href="/favicon.png" type="image/png" sizes="32x32" />
	<link rel="apple-touch-icon" href="/apple-touch-icon.png" />
	<link rel="manifest" href="/site.webmanifest" />
	<link rel="stylesheet" href="/fonts/fonts.css" />
</svelte:head>

<div style="display: contents" use:localizeSiteLinks={{ localize, code: siteLanguage.code, url: page.url }}>

{#key page.url.pathname}
	{@render children()}
{/key}
<CommandPalette />
{#if !browser || page.url.searchParams.get('focus') !== 'true'}
	<DocTreeModal currentHref={pathname} />
{/if}

</div>
