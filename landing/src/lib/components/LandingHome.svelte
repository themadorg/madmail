<script>
	import { getContext, tick } from 'svelte';
	import { page } from '$app/state';
	import { airmailContext } from '$lib/homeTemplate.js';
	import ClassicHome from './ClassicHome.svelte';

	const template = getContext(airmailContext);
	const preview = $derived(Boolean(template?.current));
	/** @type {typeof import('./airmail/Home.svelte').default | undefined} */
	let AirmailHome = $state();

	$effect(() => {
		if (!preview) return;
		let cancelled = false;

		// Static hosting serves the classic page for every query string. Fetch the
		// preview only after hydration, and keep the classic page if it fails.
		import('./airmail/Home.svelte').then(({ default: Home }) => {
			if (cancelled) return;
			AirmailHome = Home;
			const hash = page.url.hash;
			if (hash) {
				tick().then(() => {
					if (!cancelled && page.url.hash === hash) {
						document.getElementById(hash.slice(1))?.scrollIntoView();
					}
				});
			}
		}).catch((error) => {
			if (!cancelled) console.error('Unable to load Airmail preview', error);
		});

		return () => { cancelled = true; };
	});
</script>

{#if preview && AirmailHome}
	<AirmailHome />
{:else}
	<ClassicHome />
{/if}
