import { homeData } from '$lib/homeData.js';
import { prefixedLangs } from '$lib/i18n/index.js';

/** Prerender /es and /ru here; /fa belongs to the fa/[...path] edition, which loads this page for its home. */
export function entries() {
	return prefixedLangs.filter((lang) => lang !== 'fa').map((lang) => ({ lang }));
}

/** @param {{ params: { lang: 'fa' | 'es' | 'ru' } }} event */
export function load({ params }) {
	return homeData(params.lang);
}
