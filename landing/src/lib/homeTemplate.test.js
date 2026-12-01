import assert from 'node:assert/strict';
import { test } from 'node:test';
import { carryAirmail, restoreAirmailUrl } from './homeTemplate.js';

const preview = new URL('https://madmail.chat/docs/guide?new_template=true');

test('preview follows same-origin navigation and preserves queries and fragments', () => {
	assert.equal(carryAirmail('/fa/docs?focus=true#setup', preview), '/fa/docs?focus=true&new_template=true#setup');
	assert.equal(carryAirmail('../releases/v2.47.1', preview), '/releases/v2.47.1?new_template=true');
	assert.equal(carryAirmail('/blog?new_template=false', preview), '/blog?new_template=false');
	assert.equal(carryAirmail('/blog', new URL('https://madmail.chat')), '/blog');
});

test('preview leaves fragment-only links, assets, and external destinations intact', () => {
	for (const href of ['#setup', '/blog/rss.xml', '/docs/setup.md', 'https://github.com/themadorg/madmail', 'mailto:help@example.org']) {
		assert.equal(carryAirmail(href, preview), href);
	}
});

test('a tab resumes its preview after a plain URL and can explicitly exit', () => {
	const entries = new Map();
	const browserWindow = { sessionStorage: {
		getItem: key => entries.get(key),
		setItem: (key, value) => entries.set(key, value),
		removeItem: key => entries.delete(key)
	} };
	const doc = new URL('https://madmail.chat/docs?focus=true#setup');
	assert.equal(restoreAirmailUrl(doc, browserWindow), null);
	assert.equal(restoreAirmailUrl(preview, browserWindow), null);
	assert.equal(restoreAirmailUrl(doc, browserWindow)?.href, 'https://madmail.chat/docs?focus=true&new_template=true#setup');
	assert.equal(restoreAirmailUrl(new URL('https://madmail.chat/?new_template=false'), browserWindow), null);
	assert.equal(restoreAirmailUrl(doc, browserWindow), null);
});
