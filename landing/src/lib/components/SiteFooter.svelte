<script>
	import { getContext } from 'svelte';
	import { airmailContext } from '$lib/homeTemplate.js';
	import ClassicSiteFooter from './ClassicSiteFooter.svelte';

	let { spacious = false } = $props();
	const template = getContext(airmailContext);
	const Footer = $derived(template?.current?.Footer ?? ClassicSiteFooter);
</script>

<Footer {spacious} />
