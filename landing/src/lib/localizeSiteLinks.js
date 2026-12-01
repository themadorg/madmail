import { carryAirmail } from './homeTemplate.js';

/** Keep site links in the active language and template. */
export function localizeSiteLinks(node, options) {
	let settings = options;
	let frame = 0;
	const transformed = new WeakMap();

	function updateLink(link) {
		const href = link.getAttribute('href');
		const previous = transformed.get(link);
		const original = previous?.result === href ? previous.original : href;
		const localized = link.hasAttribute('hreflang') ? original : settings.localize(original);
		const result = carryAirmail(localized, settings.url);
		transformed.set(link, { original, result });
		if (result !== href) link.setAttribute('href', result);
	}
	function updateLinks() {
		frame = 0;
		node.querySelectorAll('a[href]:not([download])').forEach(updateLink);
	}
	function updateEventLink(event) {
		const link = event.target instanceof Element && event.target.closest('a[href]:not([download])');
		if (link) updateLink(link);
	}
	const linkEvents = ['click', 'auxclick', 'contextmenu'];
	for (const type of linkEvents) node.addEventListener(type, updateEventLink, true);

	function schedule() { if (!frame) frame = requestAnimationFrame(updateLinks); }
	const observer = new MutationObserver(schedule);
	observer.observe(node, { childList: true, subtree: true, attributes: true, attributeFilter: ['href'] });
	updateLinks();
	return {
		update(value) { settings = value; updateLinks(); },
		destroy() {
			observer.disconnect();
			cancelAnimationFrame(frame);
			for (const type of linkEvents) node.removeEventListener(type, updateEventLink, true);
		}
	};
}
