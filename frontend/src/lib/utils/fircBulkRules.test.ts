import { describe, expect, it } from 'vitest';
import { detectFircRuleType } from './fircBulkRules';

describe('detectFircRuleType', () => {
	it('detects namespace, wildcard, regex, ipv4 cidr and ipv6 cidr accurately', () => {
		expect(detectFircRuleType('example.com')).toBe('namespace');
		expect(detectFircRuleType('*.openai.com')).toBe('wildcard');
		expect(detectFircRuleType('^api\\.[a-z]+\\.org$')).toBe('regex');
		expect(detectFircRuleType('149.154.160.0/20')).toBe('subnet');
		expect(detectFircRuleType('1.2.3.4')).toBe('subnet');
		expect(detectFircRuleType('2001:db8::/32')).toBe('subnet6');
	});
});
