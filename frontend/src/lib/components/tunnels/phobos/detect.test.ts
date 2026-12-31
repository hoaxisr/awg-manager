// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { panelHost, phobosKind } from './detect';

const LINK = 'curl -ksL https://vpn.example.net:51821/api/install/3f9a0c71e45b28d69e13a7f04c826db5 | sh';

describe('phobosKind', () => {
	// Мутация: убрать любую ветку → красный.
	it('ссылка, файл с [instance] и команда установки — модулю', () => {
		expect(phobosKind('  PHOBOS://abc#x')).toBe('text');
		expect(phobosKind('[Interface]\nPrivateKey = k\n\n[instance]\nkey = s')).toBe('text');
		expect(phobosKind(LINK)).toBe('link');
		expect(phobosKind('http://vpn.example.net/api/install/3f9a0c71e45b28d69e13a7f04c826db5')).toBe('link');
	});

	// Мутация: не смотреть на секции → красный.
	it('обычная конфигурация и ссылка vpn:// — ядру', () => {
		expect(phobosKind('[Interface]\n# https://x.example/api/install/1\nPrivateKey = k')).toBeNull();
		expect(phobosKind('vpn://abc')).toBeNull();
		expect(phobosKind('')).toBeNull();
	});

	it('узел панели — без токена и порта', () => {
		expect(panelHost(LINK)).toBe('vpn.example.net');
	});
});
