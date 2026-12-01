import { redirect } from '@sveltejs/kit';
import { load as loadIndex } from '../../../docs/+page.js';
import { load as loadQuickSetup } from '../../../docs/quick-setup/+page.js';
import { entries as docEntries, load as loadDoc } from '../../../docs/[...path]/+page.js';

export const prerender = true;

export function entries() {
	return [{ path: '' }, { path: 'quick-setup' }, ...docEntries()];
}

export async function load(event) {
	const path = event.params.path ?? '';
	if (path === 'features') redirect(301, '/fa/docs/project/user-guide/01-what-is-chatmail');
	if (path === 'deployment') redirect(301, '/fa/docs/project/user-guide/11-deployment-ip-domain-certs');

	const params = { ...event.params, path, locale: 'fa', lang: 'fa' };
	const loader = path === '' ? loadIndex : path === 'quick-setup' ? loadQuickSetup : loadDoc;
	const data = await loader({ ...event, params });
	return { ...data, canonical: path ? `/fa/docs/${path}` : '/fa/docs' };
}
