import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

// Guard: блок .op-progress стоит в app.css отдельным правилом и не разрывает
// соседний селектор (раз уже вставлялся внутрь него и делал padding-top: 0 у всех .setting-row).
const css = readFileSync(resolve(process.cwd(), 'src/app.css'), 'utf8');

describe('app.css: полоса хода операции', () => {
	it('селектор первой строки карточки настроек цел', () => {
		expect(css).toContain('.settings-layout .card > .settings-section-label.header + .setting-row {\n\tpadding-top: 0;\n}');
		expect(css).not.toMatch(/^\.setting-row \{\n\tpadding-top: 0;\n\}/m);
	});

	it('.op-progress — самостоятельное правило с начала строки', () => {
		expect(css).toMatch(/^\.op-progress \{\n/m);
		expect(css).toMatch(/^\.op-progress::-webkit-progress-value \{\n\tbackground: var\(--accent\);/m);
	});
});
