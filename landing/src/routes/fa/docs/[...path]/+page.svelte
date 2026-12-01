<script>
	import { page } from '$app/state';
	import DocsIndex from '../../../docs/+page.svelte';
	import QuickSetup from '../../../docs/quick-setup/+page.svelte';
	import Doc from '../../../docs/[...path]/+page.svelte';

	let { data } = $props();
</script>

{#if !page.params.path}
	<DocsIndex {data} />
{:else if page.params.path === 'quick-setup'}
	<QuickSetup {data} />
{:else}
	<Doc {data} />
{/if}
