import { posts } from '$lib/blog.js';
import { langDir } from '$lib/i18n/index.js';
import { localizedHref } from '$lib/localization.js';
import { pageLang } from '$lib/pageLang.js';
import { getAllDocRoutes } from '$lib/rawDocModules.js';

/**
 * Prerendered pages carry their own language on <html> before hydration, so
 * crawlers and no-JS readers see /fa as Persian and right to left. Pages under
 * /fa also get their internal links pointed at the /fa edition.
 * @type {import('@sveltejs/kit').Handle}
 */
export function handle({ event, resolve }) {
	const lang = pageLang(event.url.pathname) ?? 'en';
	const persian = /^\/fa(?:\/|$)/.test(event.url.pathname);
	return resolve(event, {
		transformPageChunk: ({ html }) => {
			html = html.replace('<html lang="en" dir="ltr">', `<html lang="${lang}" dir="${langDir(lang)}">`);
			if (!persian) return html;
			return html.replace(/<a\b[^>]*>/g, (tag) => {
				if (/\bhreflang=|\bdownload(?:\s|=|>)/.test(tag)) return tag;
				return tag.replace(/\bhref="([^"]*)"/, (_, href) => `href="${localizedHref(href.replaceAll('&amp;', '&'), 'fa', getAllDocRoutes(), posts).replaceAll('&', '&amp;')}"`);
			});
		}
	});
}
