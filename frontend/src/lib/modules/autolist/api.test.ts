import { afterEach, describe, expect, it, vi } from 'vitest';
import { expectCorePaths } from '$lib/test-utils/corePaths';
import { moduleFetch } from '$lib/test-utils/moduleFetch.test-helper';
import { addSites, getLists, getState, getWay, hideSites, putSettings, putTarget, removeSites, unhideSites } from './api';
import { shoes } from './pages.test-helper';

afterEach(() => vi.unstubAllGlobals());

describe('autolist api', () => {
	it('paths and bodies', () => {
		const at = '/api/m/autolist';
		const domains = ['a.example'];
		return expectCorePaths([
			[getState, 'GET', `${at}/state`],
			[getLists, 'GET', `${at}/lists`],
			[() => putSettings({ enabled: true }), 'PUT', `${at}/settings`, { enabled: true }],
			[() => addSites(domains), 'POST', `${at}/add`, { domains }],
			[() => removeSites(domains), 'POST', `${at}/remove`, { domains }],
			[() => hideSites(domains), 'POST', `${at}/hide`, { domains, byHand: false }],
			[() => hideSites(domains, true), 'POST', `${at}/hide`, { domains, byHand: true }],
			[() => unhideSites(domains), 'POST', `${at}/unhide`, { domains }],
		]);
	});

	it('the way is the rule of the autolist, whatever stands before it', async () => {
		moduleFetch('autolist', shoes());
		const way = await getWay();
		expect(way.target).toEqual({ tunnel: 't1' });
		expect(way.tunnels.map((t) => t.id)).toEqual(['t1', 't2', 'proxy:p1']);
		moduleFetch('autolist', shoes(null));
		expect((await getWay()).target).toBeNull();
	});

	it('the target is written over the model just read', async () => {
		const at = '/api/m/shoes/model/autolist';
		const { sent, replies } = moduleFetch('autolist', shoes());
		replies[`PUT ${at}`] = [[200, { rev: 'r8', index: 1, target: { group: 'g' } }]];
		expect(await putTarget({ group: 'g' })).toEqual({ group: 'g' });
		expect(sent).toEqual([['PUT', at, { rev: 'r7', target: { group: 'g' } }]]);
	});
});
