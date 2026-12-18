// Закладка вкладки подписок (?tab=subscriptions) уезжает на /subscriptions
// в load — до монтирования списка туннелей.
import { describe, expect, it } from 'vitest';
import { isRedirect } from '@sveltejs/kit';
import { load } from './+page';

function run(href: string): unknown {
	// Как у SvelteKit: url.hash в load недоступен (бросает).
	const url = new URL(href, 'http://router');
	Object.defineProperty(url, 'hash', {
		get() {
			throw new Error('Cannot access event.url.hash');
		},
	});
	try {
		void load({ url } as Parameters<typeof load>[0]);
	} catch (e) {
		return e;
	}
	return undefined;
}

describe('/tunnels load', () => {
	it('?tab=subscriptions — 307 на /subscriptions с прочими параметрами', () => {
		const e = run('/tunnels?tab=subscriptions&sbDetail=a');
		expect(isRedirect(e) && { status: e.status, location: e.location }).toEqual({ status: 307, location: '/subscriptions?sbDetail=a' });
	});

	it('?tab=awg и без параметров — без переезда', () => {
		expect(run('/tunnels?tab=awg')).toBeUndefined();
		expect(run('/tunnels')).toBeUndefined();
	});
});
