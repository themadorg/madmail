<script>
	import { useSiteLanguage } from '$lib/siteLanguage.svelte.js';
	import { agentQuickstart } from '$lib/agentInstall.js';

	const { t, localize } = useSiteLanguage();
</script>

<a href={localize(agentQuickstart)}><span>{t('Give Your AI Agent an Inbox')}</span></a>

<style>
	a {
		display: inline-flex;
		min-height: 2.75rem;
		align-items: center;
		margin: 1rem 0;
		padding: 0.65rem 1.35rem;
		border: 1px solid var(--color-btn-border);
		border-radius: 999px;
		color: var(--color-btn-fg);
		font-size: 0.95rem;
		font-weight: 500;
		text-decoration: none;
	}

	a:hover {
		background-color: var(--color-hover);
	}

	a:focus-visible {
		outline: 2px solid currentColor;
		outline-offset: 4px;
	}

	@supports (background: conic-gradient(#4b5364, #fff)) {
		a {
			--agent-fill: var(--color-surface);
			position: relative;
			isolation: isolate;
			overflow: hidden;
			border: 0;
			padding: calc(0.65rem + 1px) calc(1.35rem + 1px);
		}

		a::before,
		a::after {
			content: '';
			position: absolute;
			pointer-events: none;
		}

		a::before {
			top: 50%;
			left: 50%;
			width: 115%;
			aspect-ratio: 1;
			background: conic-gradient(
				#4b5364, #78c4d2 10%, #f9fafc 17%, #8288dc 25%, #414759 43%,
				#b788d1 58%, #e8c8a9 67%, #f9fafc 72%, #798b9e 80%, #4b5364
			);
			transform: translate(-50%, -50%) rotate(125deg);
		}

		a::after {
			inset: 2px;
			border-radius: inherit;
			background: var(--agent-fill);
		}

		a:hover, a:focus-visible {
			--agent-fill: var(--color-hover);
		}

		span {
			position: relative;
			z-index: 1;
		}

		@media (prefers-reduced-motion: no-preference) {
			a::before {
				animation: metal-rim 4s linear infinite;
			}
		}
	}

	@keyframes metal-rim {
		from { transform: translate(-50%, -50%) rotate(125deg); }
		to { transform: translate(-50%, -50%) rotate(485deg); }
	}
</style>
