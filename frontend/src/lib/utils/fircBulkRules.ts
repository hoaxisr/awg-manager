import type { FircRuleType } from '$lib/types/firc';

/** Auto-detect FIRC rule type from raw pattern syntax. */
export function detectFircRuleType(line: string): FircRuleType {
	const t = line.trim();
	if (/^\d{1,3}(\.\d{1,3}){3}(\/\d{1,2})?$/.test(t)) return 'subnet';
	if (t.includes(':') && /^[0-9a-fA-F:/]+$/.test(t)) return 'subnet6';
	if (t.includes('*')) return 'wildcard';
	if (t.startsWith('^') || t.endsWith('$') || t.includes('\\')) return 'regex';
	return 'namespace';
}
