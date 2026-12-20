import { describe, expect, it } from 'vitest';
import type { ConntrackConnection, FlowRouting } from '$lib/types';
import {
	connKey,
	groupConnections,
	routeLabel,
	routeVariant,
	normProto,
	filterRoute,
	patchFilters,
	reconcile,
	emptyFilters,
	hostKey,
	canReset,
	evidenceSignature,
	routingEvidenceSignature,
	needsLateDnsRefresh,
} from './connectionsView';

function conn(over: Partial<ConntrackConnection>): ConntrackConnection {
	return {
		protocol: 'tcp', src: '192.168.0.5', dst: '1.2.3.4', srcPort: 1000, dstPort: 443,
		state: 'ESTABLISHED', packets: 1, bytes: 30, bytesIn: 20, bytesOut: 10, ttl: 100,
		routeClass: 'direct', interface: 'eth3', tunnelId: '', tunnelName: '',
		clientMac: '', clientName: '',
		...over,
	};
}

describe('connKey', () => {
	it('строит стабильный ключ по 5-tuple', () => {
		expect(connKey(conn({}))).toBe('tcp|192.168.0.5:1000|1.2.3.4:443');
	});
});

describe('groupConnections', () => {
	it('client: группирует по имени клиента с fallback на src', () => {
		const groups = groupConnections(
			[
				conn({ clientName: 'Phone' }),
				conn({ clientName: 'Phone', dstPort: 80 }),
				conn({ src: '192.168.0.9' }),
			],
			'client',
		);
		expect(groups).toHaveLength(2);
		expect(groups[0].name).toBe('Phone');
		expect(groups[0].conns).toHaveLength(2);
		expect(groups[0].sub).toBe('192.168.0.5');
		expect(groups[0].bytesIn).toBe(40);
		expect(groups[1].name).toBe('192.168.0.9');
		expect(groups[1].sub).toBe('');
	});

	it('host: группирует по dst', () => {
		const groups = groupConnections(
			[conn({}), conn({ srcPort: 2 }), conn({ dst: '9.9.9.9' })],
			'host',
		);
		expect(groups[0].name).toBe('1.2.3.4');
		expect(groups[0].conns).toHaveLength(2);
		expect(groups[1].name).toBe('9.9.9.9');
	});
});

describe('route helpers', () => {
	it('лейбл и вариант по routeClass', () => {
		expect(routeLabel(conn({ routeClass: 'tunnel', tunnelName: 'VPS' }))).toBe('VPS');
		expect(routeLabel(conn({ routeClass: 'singbox' }))).toBe('sing-box');
		expect(routeLabel(conn({ routeClass: 'local' }))).toBe('Локально');
		expect(routeLabel(conn({ routeClass: 'direct', interface: '' }))).toBe('—');
		expect(routeVariant(conn({ routeClass: 'tunnel' }))).toBe('accent');
		expect(routeVariant(conn({ routeClass: 'singbox' }))).toBe('info');
		expect(routeVariant(conn({ routeClass: 'direct' }))).toBe('muted');
	});
	it('normProto сводит icmpv6 к icmp', () => {
		expect(normProto('ICMPv6')).toBe('icmp');
		expect(normProto('TCP')).toBe('tcp');
	});
	it('engine=singbox всегда имеет лейбл sing-box и вариант info (включая legacy routeClass=local)', () => {
		expect(routeLabel(conn({ engine: 'singbox', routeClass: 'local' }))).toBe('sing-box');
		expect(routeVariant(conn({ engine: 'singbox', routeClass: 'local' }))).toBe('info');
		expect(routeLabel(conn({ engine: 'singbox', routeClass: 'direct', mode: 'redirect' }))).toBe('sing-box');
		expect(routeVariant(conn({ engine: 'singbox', routeClass: 'direct', mode: 'redirect' }))).toBe('info');
	});
});

describe('filterRoute', () => {
	it('снимает @ только у трёх известных классов маршрута', () => {
		expect(filterRoute('@direct')).toBe('direct');
		expect(filterRoute('@singbox')).toBe('singbox');
		expect(filterRoute('@local')).toBe('local');
		expect(filterRoute('@other')).toBe('@other');
		expect(filterRoute('t:vps')).toBe('t:vps');
		expect(filterRoute('sb:proxy')).toBe('sb:proxy');
	});
});

describe('engine switch', () => {
	const routing = (over: Partial<FlowRouting>): FlowRouting => ({
		configured: '',
		state: '',
		mode: '',
		clash: '',
		active: 'singbox',
		mixed: false,
		firc: false,
		singbox: true,
		selection: false,
		...over,
	});

	it('patchFilters и reconcile меняют движок, сохраняя clientKey', () => {
		const oldPatch = { ...emptyFilters(), clientKey: 'client-a', engine: 'firc', groupId: 'grp' };
		const toSingbox = patchFilters(oldPatch, { engine: 'singbox' });
		expect(toSingbox.engine).toBe('singbox');
		expect(toSingbox.groupId).toBe('');
		expect(toSingbox.clientKey).toBe('client-a');
		expect(toSingbox.inferredEngine).toBeUndefined();

		const oldSB = {
			...emptyFilters(),
			clientKey: 'client-a',
			engine: 'singbox',
			ruleKey: 'r1',
			outboundKey: 'o1',
			selectionKey: 's1',
		};
		const toFirc = patchFilters(oldSB, { engine: 'firc' });
		expect(toFirc.engine).toBe('firc');
		expect(toFirc.ruleKey).toBe('');
		expect(toFirc.outboundKey).toBe('');
		expect(toFirc.selectionKey).toBe('');
		expect(toFirc.clientKey).toBe('client-a');
		expect(toFirc.inferredEngine).toBeUndefined();

		const singbox = routing({});
		const firc = routing({ active: 'firc', firc: true, singbox: false });

		const clearedFirc = reconcile(
			{ ...emptyFilters(), clientKey: 'client-a', engine: 'firc', groupId: 'grp', inferredEngine: true },
			singbox,
		);
		expect(clearedFirc.engine).toBe('');
		expect(clearedFirc.groupId).toBe('');
		expect(clearedFirc.clientKey).toBe('client-a');
		expect(clearedFirc.inferredEngine).toBeUndefined();

		const clearedSingbox = reconcile({ ...oldSB, inferredEngine: true }, firc);
		expect(clearedSingbox.engine).toBe('');
		expect(clearedSingbox.ruleKey).toBe('');
		expect(clearedSingbox.outboundKey).toBe('');
		expect(clearedSingbox.selectionKey).toBe('');
		expect(clearedSingbox.clientKey).toBe('client-a');
		expect(clearedSingbox.inferredEngine).toBeUndefined();
	});

	it('сохраняет явный engine и снимает автовыведенный после последних ограничений', () => {
		let explicitFirc = patchFilters(emptyFilters(), { engine: 'firc' });
		explicitFirc = patchFilters(explicitFirc, { groupId: 'grp' });
		expect(explicitFirc.engine).toBe('firc');
		expect(explicitFirc.inferredEngine).toBeUndefined();
		explicitFirc = patchFilters(explicitFirc, { groupId: '' });
		expect(explicitFirc.engine).toBe('firc');
		expect(explicitFirc.inferredEngine).toBeUndefined();

		let explicitSB = patchFilters(emptyFilters(), { engine: 'singbox' });
		explicitSB = patchFilters(explicitSB, { ruleKey: 'r1' });
		explicitSB = patchFilters(explicitSB, { selectionKey: 's1' });
		explicitSB = patchFilters(explicitSB, { outboundKey: 'o1' });
		expect(explicitSB.inferredEngine).toBeUndefined();
		explicitSB = patchFilters(explicitSB, { ruleKey: '' });
		expect(explicitSB.engine).toBe('singbox');
		explicitSB = patchFilters(explicitSB, { selectionKey: '' });
		expect(explicitSB.engine).toBe('singbox');
		explicitSB = patchFilters(explicitSB, { outboundKey: '' });
		expect(explicitSB.engine).toBe('singbox');
		expect(explicitSB.inferredEngine).toBeUndefined();

		let autoFirc = patchFilters(emptyFilters(), { groupId: 'grp' });
		expect(autoFirc.engine).toBe('firc');
		expect(autoFirc.inferredEngine).toBe(true);
		autoFirc = patchFilters(autoFirc, { groupId: '' });
		expect(autoFirc.engine).toBe('');
		expect(autoFirc.inferredEngine).toBeUndefined();

		let autoSB = patchFilters(emptyFilters(), { ruleKey: 'r1' });
		autoSB = patchFilters(autoSB, { selectionKey: 's1' });
		autoSB = patchFilters(autoSB, { outboundKey: 'o1' });
		expect(autoSB.engine).toBe('singbox');
		expect(autoSB.inferredEngine).toBe(true);
		autoSB = patchFilters(autoSB, { ruleKey: '' });
		expect(autoSB.engine).toBe('singbox');
		expect(autoSB.inferredEngine).toBe(true);
		autoSB = patchFilters(autoSB, { selectionKey: '' });
		expect(autoSB.engine).toBe('singbox');
		expect(autoSB.inferredEngine).toBe(true);
		autoSB = patchFilters(autoSB, { outboundKey: '' });
		expect(autoSB.engine).toBe('');
		expect(autoSB.inferredEngine).toBeUndefined();

		let repeated = patchFilters(emptyFilters(), { groupId: 'grp' });
		expect(repeated.inferredEngine).toBe(true);
		repeated = patchFilters(repeated, { engine: 'firc' });
		expect(repeated.inferredEngine).toBeUndefined();
		repeated = patchFilters(repeated, { groupId: '' });
		expect(repeated.engine).toBe('firc');

		let reset = patchFilters(emptyFilters(), { ruleKey: 'r1' });
		expect(reset.inferredEngine).toBe(true);
		reset = patchFilters(reset, emptyFilters());
		expect(reset.engine).toBe('');
		expect(reset.inferredEngine).toBeUndefined();

		let mixed = patchFilters(emptyFilters(), { groupId: 'grp' });
		expect(mixed.inferredEngine).toBe(true);
		mixed = patchFilters(mixed, { mode: 'mixed' });
		expect(mixed.engine).toBe('');
		expect(mixed.inferredEngine).toBeUndefined();
	});

	it('reconcile при смене профиля и потере selection различает явный и выведенный engine', () => {
		const singbox = routing({});
		const singboxNoSel = routing({ selection: false });
		const singboxSel = routing({ selection: true });
		const firc = routing({ active: 'firc', firc: true, singbox: false });
		const noEngine = routing({ active: '', mixed: false, firc: false, singbox: false });
		const mixed = routing({ active: 'firc', mixed: true, firc: true, singbox: true, selection: false });

		const explicitFirc = reconcile(
			{ ...emptyFilters(), engine: 'firc', groupId: 'grp' },
			singbox,
		);
		expect(explicitFirc.engine).toBe('');
		expect(explicitFirc.groupId).toBe('');
		expect(explicitFirc.inferredEngine).toBeUndefined();

		const autoFirc = reconcile(
			{ ...emptyFilters(), engine: 'firc', groupId: 'grp', inferredEngine: true },
			singbox,
		);
		expect(autoFirc.engine).toBe('');
		expect(autoFirc.groupId).toBe('');
		expect(autoFirc.inferredEngine).toBeUndefined();

		const explicitSB = reconcile(
			{ ...emptyFilters(), engine: 'singbox', ruleKey: 'r1' },
			firc,
		);
		expect(explicitSB.engine).toBe('');
		expect(explicitSB.ruleKey).toBe('');
		expect(explicitSB.inferredEngine).toBeUndefined();

		const noEngineFirc = reconcile(
			{ ...emptyFilters(), engine: 'firc', groupId: 'grp' },
			noEngine,
		);
		expect(noEngineFirc.engine).toBe('');
		expect(noEngineFirc.groupId).toBe('');

		const noEngineSB = reconcile(
			{ ...emptyFilters(), engine: 'singbox', ruleKey: 'r1' },
			noEngine,
		);
		expect(noEngineSB.engine).toBe('');
		expect(noEngineSB.ruleKey).toBe('');

		const mixedFirc = reconcile(
			{ ...emptyFilters(), engine: 'firc', groupId: 'grp' },
			mixed,
		);
		expect(mixedFirc.engine).toBe('firc');
		expect(mixedFirc.groupId).toBe('grp');
		expect(mixedFirc.inferredEngine).toBeUndefined();

		const mixedSB = reconcile(
			{ ...emptyFilters(), engine: 'singbox', selectionKey: 's1' },
			mixed,
		);
		expect(mixedSB.engine).toBe('singbox');
		expect(mixedSB.selectionKey).toBe('');
		expect(mixedSB.inferredEngine).toBeUndefined();

		const mixedAutoSel = reconcile(
			{ ...emptyFilters(), engine: 'singbox', selectionKey: 's1', inferredEngine: true },
			mixed,
		);
		expect(mixedAutoSel.engine).toBe('');
		expect(mixedAutoSel.selectionKey).toBe('');
		expect(mixedAutoSel.inferredEngine).toBeUndefined();

		const explicitSel = reconcile(
			{ ...emptyFilters(), engine: 'singbox', selectionKey: 's1' },
			singboxNoSel,
		);
		expect(explicitSel.engine).toBe('singbox');
		expect(explicitSel.selectionKey).toBe('');
		expect(explicitSel.inferredEngine).toBeUndefined();

		const autoSel = reconcile(
			{ ...emptyFilters(), engine: 'singbox', selectionKey: 's1', inferredEngine: true },
			singboxNoSel,
		);
		expect(autoSel.engine).toBe('');
		expect(autoSel.selectionKey).toBe('');
		expect(autoSel.inferredEngine).toBeUndefined();

		const autoSelWithRule = reconcile(
			{ ...emptyFilters(), engine: 'singbox', ruleKey: 'r1', selectionKey: 's1', inferredEngine: true },
			singboxNoSel,
		);
		expect(autoSelWithRule.engine).toBe('singbox');
		expect(autoSelWithRule.selectionKey).toBe('');
		expect(autoSelWithRule.inferredEngine).toBe(true);

		const keptSel = reconcile(
			{ ...emptyFilters(), engine: 'singbox', selectionKey: 's1', inferredEngine: true },
			singboxSel,
		);
		expect(keptSel.engine).toBe('singbox');
		expect(keptSel.selectionKey).toBe('s1');
	});
});

describe('hostKey', () => {
	it('отдаёт приоритет ключу сервера и отказывает proxy без цели', () => {
		expect(hostKey(conn({ destinationKey: 'srv:443', domain: 'example.com' }))).toBe('srv:443');
		expect(hostKey(conn({ mode: 'mixed' }))).toBe('');
		expect(hostKey(conn({ mode: 'http' }))).toBe('');
		expect(hostKey(conn({ mode: 'socks' }))).toBe('');
		expect(hostKey(conn({ mode: 'socks', targetIP: '5.6.7.8' }))).toBe('ip:5.6.7.8');
	});
});

describe('late DNS evidence helpers', () => {
	const fircRouting: FlowRouting = {
		configured: 'firc',
		active: 'firc',
		state: 'active',
		mode: 'fakeip',
		clash: '',
		firc: true,
		singbox: false,
		selection: false,
	};

	it('evidenceSignature стабильно реагирует только на значимые поля маршрута', () => {
		const base = conn({ flowId: 'a', generation: '0:1', engine: 'firc', bytes: 100, bytesIn: 50, bytesOut: 50 });
		expect(evidenceSignature(base)).toBe(
			evidenceSignature({ ...base, flowId: 'b', bytes: 500, bytesIn: 250, bytesOut: 250, ttl: 99 }),
		);
		expect(evidenceSignature(base)).not.toBe(evidenceSignature({ ...base, domain: 'example.org' }));
		expect(evidenceSignature(base)).not.toBe(evidenceSignature({ ...base, fakeIp: '198.18.0.5' }));
		expect(evidenceSignature(base)).not.toBe(evidenceSignature({ ...base, realIp: '93.184.216.34' }));
		expect(evidenceSignature(base)).not.toBe(evidenceSignature({ ...base, poolRisk: true }));
		expect(evidenceSignature(base)).not.toBe(evidenceSignature({ ...base, ambiguous: true }));
		expect(evidenceSignature(base)).not.toBe(evidenceSignature({ ...base, outbound: 'direct' }));
		expect(evidenceSignature(base)).not.toBe(evidenceSignature({ ...base, exitType: 'direct' }));
		expect(evidenceSignature(base)).not.toBe(evidenceSignature({ ...base, groupId: 'g1' }));
	});

	it('routingEvidenceSignature различает причины деградации маршрутизации', () => {
		expect(routingEvidenceSignature(fircRouting)).toBe(routingEvidenceSignature({ ...fircRouting }));
		expect(routingEvidenceSignature(fircRouting)).not.toBe(
			routingEvidenceSignature({ ...fircRouting, dnsReason: 'gap' }),
		);
		expect(routingEvidenceSignature(fircRouting)).not.toBe(
			routingEvidenceSignature({ ...fircRouting, clashReason: 'read' }),
		);
		expect(routingEvidenceSignature(undefined)).not.toBe(routingEvidenceSignature(fircRouting));
	});

	it('needsLateDnsRefresh включается только для AWGM Route pool-потока без домена/FakeIP и без dnsReason', () => {
		const poolFlow = conn({ engine: 'firc', poolRisk: true, domain: '', fakeIp: '' });
		expect(needsLateDnsRefresh(poolFlow, fircRouting, false)).toBe(true);
		expect(needsLateDnsRefresh(poolFlow, undefined, false)).toBe(true);
		expect(needsLateDnsRefresh({ ...poolFlow, poolRisk: false }, fircRouting, true)).toBe(true);
		expect(needsLateDnsRefresh({ ...poolFlow, poolRisk: false }, fircRouting, false)).toBe(false);
		expect(needsLateDnsRefresh({ ...poolFlow, domain: 'example.org' }, fircRouting, true)).toBe(false);
		expect(needsLateDnsRefresh({ ...poolFlow, fakeIp: '198.18.0.2' }, fircRouting, true)).toBe(false);
		expect(needsLateDnsRefresh(poolFlow, { ...fircRouting, dnsReason: 'read' }, true)).toBe(false);
		expect(needsLateDnsRefresh(poolFlow, { ...fircRouting, active: 'singbox' }, true)).toBe(false);
		expect(needsLateDnsRefresh({ ...poolFlow, engine: 'singbox' }, fircRouting, true)).toBe(false);
	});
});

describe('canReset', () => {
	it('проверяет generation при наличии flowId, протокол и порты', () => {
		expect(canReset(conn({ flowId: '', generation: '' }))).toBe(true);
		expect(canReset(conn({ flowId: 'f1', generation: '0:11' }))).toBe(true);
		expect(canReset(conn({ flowId: 'f1', generation: '' }))).toBe(false);
		expect(canReset(conn({ flowId: 'f1', generation: undefined }))).toBe(false);
		expect(canReset(conn({ protocol: 'UDP', flowId: 'f1', generation: '0:11' }))).toBe(true);
		expect(canReset(conn({ protocol: 'icmp' }))).toBe(false);
		expect(canReset(conn({ srcPort: 0 }))).toBe(false);
		expect(canReset(conn({ dstPort: 70000 }))).toBe(false);
	});
});
