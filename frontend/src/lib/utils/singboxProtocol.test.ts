import { describe, it, expect } from 'vitest';
import { protocolLabel } from './singboxProtocol';

describe('protocolLabel', () => {
	it('известные — метка; неизвестный (новее фронта) — с заглавной; пусто — «—»', () => {
		expect(protocolLabel('hysteria2')).toBe('Hysteria2');
		expect(protocolLabel('tuic')).toBe('Tuic');
		expect(protocolLabel(undefined)).toBe('—');
		expect(protocolLabel('')).toBe('—');
	});
});
