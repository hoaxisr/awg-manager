// «Всё остальное» (`policy.rest`) — цель наравне с правилом: где она считается.
import { describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { errorText } from './errors';
import { members, model, proxy, rule } from './fixtures.test-helper';
import { draftOf, fieldPlace, groupUsers, policyOf, problems, removeGroup, sameModel, setRest } from './model';
import { usedByOf } from './proxy/rows';
import { proxyErrorText } from './proxy/proxyWords';
import { delayTargets, tunnelIds } from './view';
import { placesText, placeText } from './words';

const REST_GROUP = model({
	groups: [{ tag: 'g', title: 'Быстрые', kind: 'selector', members: members('t-1') }],
	rules: [rule({ domains: ['a.example'] })],
	policy: { enabled: true, rest: { group: 'g' } },
});
const REST_TUNNEL = model({ policy: { enabled: true, rest: { tunnel: 't-rest' } } });

describe('shoes policy: «Всё остальное» is a target', () => {
	it('holds its group: it is used and cannot be removed, also while the switch is off', () => {
		const off = model({ ...REST_GROUP, policy: { enabled: false, rest: { group: 'g' } } });
		expect(groupUsers(off, 'g')).toEqual({ rules: [], rest: true });
		expect(removeGroup(draftOf(off), 'g')).toBeNull();
		expect(placesText(off, groupUsers(off, 'g'))).toBe('«Всё остальное»');
	});

	it('the switch lets its group go; back on, the saved one returns unless it was removed', () => {
		const off = model({ ...REST_GROUP, policy: policyOf(REST_GROUP, REST_GROUP, false) });
		expect(off.policy).toEqual({ enabled: false, rest: 'direct' });
		expect(policyOf(off, REST_GROUP, true)).toEqual(REST_GROUP.policy);
		const removed = removeGroup(draftOf(off), 'g');
		expect(removed).not.toBeNull();
		expect(policyOf(removed!.model, REST_GROUP, true)).toEqual({ enabled: true, rest: 'direct' });
		expect(policyOf(REST_TUNNEL, REST_TUNNEL, true)).toEqual(REST_TUNNEL.policy);
	});

	it('its tunnel is checked and stays among the choices', () => {
		expect(delayTargets(REST_TUNNEL)).toEqual(['t-rest']);
		expect(tunnelIds(REST_TUNNEL, null, [])).toEqual(['t-rest']);
	});

	it('is changed by its own write and counted by sameModel', () => {
		const d = setRest(draftOf(REST_TUNNEL), 'block');
		expect(d.model.policy).toEqual({ enabled: true, rest: 'block' });
		expect(sameModel(d.model, REST_TUNNEL)).toBe(false);
	});

	it('not chosen — a problem at its row', () => {
		const m1 = model({ policy: { enabled: true, rest: { tunnel: '' } } });
		expect(problems(m1)).toEqual([{ place: { section: 'rules', index: 'rest', field: 'target' }, kind: 'noTarget' }]);
	});

	it('a refusal of the module is placed at it and worded as a target', () => {
		for (const field of ['policy.rest', 'policy.rest.tunnel']) {
			expect(fieldPlace(field)).toEqual({ section: 'rules', index: 'rest', field: 'target' });
		}
		expect(fieldPlace('policy.restless')).toEqual({ section: 'model' });
		expect(placeText(fieldPlace('policy.rest'), REST_TUNNEL)).toBe(m.m_shoes_rule_rest());
		expect(errorText(new ApiError('shoes.invalid_model', '', 400, { field: 'policy.rest' }), 'save')).toBe(m.m_shoes_field_target());
	});

	it('holds a proxy: it is named with a link to the row', () => {
		const held = model({ policy: { enabled: true, rest: { proxy: 'p1' } } });
		expect(usedByOf(proxy(), held)).toEqual([{ title: m.m_shoes_rule_rest(), href: '/engine/shoes?rule=rest', icon: 'globe' }]);
		expect(usedByOf(proxy({ id: 'p2' }), held)).toEqual([]);
	});

	it('the refusal of the module to remove a proxy names it, or says so without names', () => {
		const refused = (used: object) => proxyErrorText(new ApiError('shoes.proxy_in_use', '', 409, used as Record<string, unknown>), model());
		expect(refused({ rules: [], groups: [], rest: true })).toBe(m.m_shoes_proxy_error_in_use({ places: '«Всё остальное»' }));
		expect(refused({ rules: [], groups: [] })).toBe(m.m_shoes_proxy_error_in_use_unnamed());
	});
});
