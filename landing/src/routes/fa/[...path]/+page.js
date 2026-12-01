import { error, redirect } from '@sveltejs/kit';
import { posts } from '$lib/blog.js';
import { releases } from '$lib/releases.js';

export const prerender = true;

const pages = {
	'': () => Promise.all([import('../../[lang=locale]/+page.js'), import('../../[lang=locale]/+page.svelte')]),
	blog: () => Promise.all([import('../../blog/+page.js'), import('../../blog/+page.svelte')]),
	releases: () => Promise.all([import('../../releases/+page.js'), import('../../releases/+page.svelte')]),
	phone: () => Promise.all([import('../../phone/+page.js'), import('../../phone/+page.svelte')]),
	'phone/install': () => Promise.all([import('../../phone/install/+page.js'), import('../../phone/install/+page.svelte')]),
	'phone/faq': () => Promise.all([import('../../phone/faq/+page.js'), import('../../phone/faq/+page.svelte')])
};

export function entries() {
	return [...new Set([
		...Object.keys(pages),
		...posts.map((post) => `blog/${post.slug}`),
		...releases.map((release) => `releases/${release.tag_name}`)
	])].map((path) => ({ path }));
}

export async function load(event) {
	const path = event.params.path ?? '';
	let modules;
	const params = { ...event.params, locale: 'fa', lang: 'fa' };
	if (path === 'mobile') redirect(301, '/fa/phone');
	if (pages[path]) modules = await pages[path]();
	else if (path.startsWith('blog/')) {
		const slug = path.slice(5);
		const post = posts.find((post) => post.slug === slug);
		params.slug = posts.find((other) => post && other.translation === post.translation && other.language === 'fa')?.slug ?? slug;
		modules = await Promise.all([import('../../blog/[slug]/+page.js'), import('../../blog/[slug]/+page.svelte')]);
	} else if (path.startsWith('releases/')) {
		params.tag = path.slice(9);
		modules = await Promise.all([import('../../releases/[tag]/+page.js'), import('../../releases/[tag]/+page.svelte')]);
	} else error(404, 'Page not found');
	const [loader, component] = modules;
	const data = await loader.load({ ...event, params });
	return { ...data, canonical: `/fa${path ? `/${path}` : ''}`, LocalizedPage: component.default };
}
