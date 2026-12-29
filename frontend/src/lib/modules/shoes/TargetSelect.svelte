<script lang="ts">
	// Направление правила: группа, туннель, прокси, «Напрямую» или «Заблокировать». `tunnels` — вместе с прокси.
	import { m } from '$lib/i18n';
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import type { CoreTunnel, Model, ShoesState, Target } from './api';
	import { memberKey, memberOf, noTarget, proxyOf } from './model';
	import { titleOf, tunnelIds, tunnelUse } from './view';
	import { tunnelLabel } from './words';

	interface Props {
		target: Target;
		model: Model;
		state: ShoesState | null;
		/** `null` — список не получен: выбор — из туннелей, которые уже есть в настройках. */
		tunnels: CoreTunnel[] | null;
		label?: string;
		ariaLabel?: string;
		/** Без рамки — в строке таблицы. */
		plain?: boolean;
		error?: string;
		onchange: (t: Target) => void;
	}

	let { target, model, state: s, tunnels, label, ariaLabel, plain = false, error, onchange }: Props = $props();

	const keyOf = (t: Target): string => {
		if (typeof t === 'string') return t;
		if (noTarget(t)) return '';
		return 'group' in t ? `group:${t.group}` : `tunnel:${memberKey(t)}`;
	};

	const own = $derived(typeof target === 'object' && !('group' in target) && !noTarget(target) ? memberKey(target) : null);
	const ids = $derived(tunnelIds(model, tunnels, own === null ? [] : [own]));
	const gone = $derived(own !== null && proxyOf(own) !== null && tunnelUse(own, s, tunnels) === 'deleted');

	const choices = $derived<{ target: Target; label: string; group?: string }[]>([
		{ target: 'direct', label: m.m_shoes_target_direct() },
		{ target: 'block', label: m.m_shoes_target_block() },
		...model.groups.map((g) => ({ target: { group: g.tag }, label: titleOf(g), group: m.m_shoes_target_groups() })),
		// Разделы идут подряд: сначала туннели, потом прокси.
		...[false, true].flatMap((proxies) =>
			ids
				.filter((id) => (proxyOf(id) !== null) === proxies)
				.map((id) => ({
					target: memberOf(id),
					label: tunnelLabel(id, s, tunnels),
					group: proxies ? m.m_shoes_target_proxies() : m.m_shoes_target_tunnels(),
				})),
		),
	]);
	const options = $derived<DropdownOption[]>(choices.map((c) => ({ value: keyOf(c.target), label: c.label, group: c.group })));

	function choose(key: string): void {
		const choice = choices.find((c) => keyOf(c.target) === key);
		if (choice) onchange(choice.target);
	}
</script>

<Dropdown
	value={keyOf(target)}
	{options}
	{label}
	{ariaLabel}
	{plain}
	{error}
	hint={gone && !plain ? m.m_shoes_proxy_target_gone() : undefined}
	placeholder={m.m_shoes_target_none()}
	fullWidth
	onchange={choose}
/>
