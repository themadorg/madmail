const queryKey = 'new_template';
const queryValue = 'true';
const sessionKey = 'madmail-airmail-preview';

/** @param {URLSearchParams} params */
export function wantsAirmail(params) {
	return params.get(queryKey) === queryValue;
}

export const airmailContext = Symbol('airmail-template');

/** Carry the current preview to same-origin pages, including relative links. */
export function carryAirmail(href, current) {
	if (!wantsAirmail(current.searchParams) || !href || href.startsWith('#')) return href;
	let target;
	try {
		target = new URL(href, current);
	} catch {
		return href;
	}
	if (target.origin !== current.origin || !/^https?:$/.test(target.protocol)) return href;
	if (/\.(?:md|txt|xml|json|css|js|png|jpe?g|webp|svg|ico|woff2?|ttf|pdf|apk|exe|zip|gz|html?)$/i.test(target.pathname)) return href;
	if (!target.searchParams.has(queryKey)) target.searchParams.set(queryKey, queryValue);
	return target.pathname + target.search + target.hash;
}

/** Restore the opt-in when an in-tab load or redirect drops the flag. */
export function restoreAirmailUrl(url, browserWindow) {
	try {
		const storage = browserWindow.sessionStorage;
		if (url.searchParams.has(queryKey)) {
			if (wantsAirmail(url.searchParams)) storage.setItem(sessionKey, queryValue);
			else storage.removeItem(sessionKey);
		} else if (storage.getItem(sessionKey) === queryValue) {
			const restored = new URL(url);
			restored.searchParams.set(queryKey, queryValue);
			return restored;
		}
	} catch {
		// Explicit query links still work when browser storage is unavailable.
	}
	return null;
}
