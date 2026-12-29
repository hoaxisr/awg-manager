// Правила, которые ничего не сделают: такое же есть выше — в этой группе или в другой.
import type { DeviceSelector, Group, Rule } from './groupTypes';

export interface Overlap {
	/** Группа с правилом выше. */
	group: string;
	name: string;
	/** Только для части устройств: остальным достанется это правило. */
	partly: boolean;
}

const keyOf = (r: Rule) => [r.type, r.rule.toLowerCase(), r.proto, r.ports].join(' ');

/** Верхняя группа забирает все устройства нижней. */
function coversDevices(upper: DeviceSelector = {}, lower: DeviceSelector = {}): boolean {
	const { allow = [], deny = [] } = upper;
	const { allow: onlyBelow = [], deny: exceptBelow = [] } = lower;
	if (allow.length === 0 && deny.length === 0) return true;
	return allow.length === onlyBelow.length && allow.every((e) => onlyBelow.includes(e)) && deny.every((e) => exceptBelow.includes(e));
}

/** Для правил группы `id`; `groups` — по порядку. Выключенное никого не перекрывает. */
export function overlapsOf(groups: Group[], id: string): Map<string, Overlap> {
	const above = new Map<string, { group: Group; rule: Rule }[]>();
	const found = new Map<string, Overlap>();
	for (const group of groups) {
		for (const rule of group.rules ?? []) {
			const key = keyOf(rule);
			const before = above.get(key) ?? [];
			if (group.id === id) {
				// Одно имя с разными ответами в одной группе — не повтор: отвечают оба.
				const rivals = before.filter((x) => x.group !== group || (x.rule.answer ?? '') === (rule.answer ?? ''));
				const whole = rivals.find((x) => coversDevices(x.group.devices, group.devices));
				const rival = whole ?? rivals[0];
				if (rival) found.set(rule.id, { group: rival.group.id, name: rival.group.name, partly: !whole });
			}
			if (group.enable && rule.enable) above.set(key, [...before, { group, rule }]);
		}
		if (group.id === id) break;
	}
	return found;
}
