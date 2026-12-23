import { describe, expect, it } from 'vitest';
import type { AWGTunnel } from '$lib/types';
import { errorTab, formFromTunnel, joinAddress, payloadFromForm, splitAddress, tunnelFormErrors } from './tunnelForm';

const tunnel = {
	id: 'awg0',
	name: 'NL',
	interface: { privateKey: 'k', address: '10.0.0.2/32, fd00::2/128', mtu: 1420, jc: 0, jmin: 0, jmax: 0, s1: 0, s2: 0, s3: 0, s4: 0, h1: '', h2: '', h3: '', h4: '' },
	peer: { publicKey: 'p', endpoint: 'nl.example:51820', allowedIPs: ['0.0.0.0/0', '::/0'], persistentKeepalive: 25 },
} as unknown as AWGTunnel;
const base = () => formFromTunnel(tunnel);

describe('адрес', () => {
	it('делится на v4 и v6 и собирается обратно', () => {
		expect(splitAddress('10.0.0.2/32,fd00::2/128')).toEqual({ v4: '10.0.0.2/32', v6: 'fd00::2/128' });
		expect(joinAddress('10.0.0.2/32', 'fd00::2/128')).toBe('10.0.0.2/32, fd00::2/128');
		expect(joinAddress('10.0.0.2/32', '')).toBe('10.0.0.2/32');
	});
});

describe('payloadFromForm', () => {
	it('без правок отдаёт то же, что пришло; непоказанное не теряется', () => {
		const p = payloadFromForm(base(), tunnel, null);
		expect(p.interface).toMatchObject({ privateKey: 'k', address: '10.0.0.2/32, fd00::2/128', mtu: 1420, jc: 0 });
		expect(p.peer).toMatchObject({ publicKey: 'p', endpoint: 'nl.example:51820', allowedIPs: ['0.0.0.0/0', '::/0'] });
	});

	it('у обфусцированного endpoint — прежний локальный релей', () => {
		const obf = { flavor: 'phobos', target: 'x:1', key: 'k', masking: 'NONE', maxDummy: 0, localPort: 5 } as const;
		expect(payloadFromForm({ ...base(), endpoint: 'other:1' }, tunnel, { ...obf }).peer?.endpoint).toBe('nl.example:51820');
	});
});

describe('tunnelFormErrors', () => {
	const errs = (over: object, obf = false) => tunnelFormErrors({ ...base(), ...over }, base(), obf);

	it('правка без порта, пустое имя — ошибки у своих полей', () => {
		expect(Object.keys(errs({ endpoint: 'nl.example', name: '' })).sort()).toEqual(['endpoint', 'name']);
		expect(errs({ endpoint: 'other.example:51820' })).toEqual({});
	});

	it('непринятое схемой значение, которое пришло с туннелем, сохранять не мешает', () => {
		const old = { ...base(), endpoint: 'relay' };
		expect(tunnelFormErrors({ ...old, name: 'X' }, old, false)).toEqual({});
	});

	it('у обфусцированного endpoint не проверяется', () => {
		expect(errs({ endpoint: '' }, true)).toEqual({});
	});

	it('зависимая ошибка: ключ не трогали, но уменьшили S1', () => {
		const key = { ...base(), headerProtectionKey: 'k', s1: 20, s2: 20, s3: 20, s4: 20 };
		expect(Object.keys(tunnelFormErrors({ ...key, s1: 4 }, key, false))).toEqual(['headerProtectionKey']);
	});
});

describe('errorTab', () => {
	it('основные поля первыми', () => {
		expect(errorTab({ jc: ['x'], name: ['y'] })).toBe('basic');
		expect(errorTab({ jc: ['x'] })).toBe('obfuscation');
	});
});
