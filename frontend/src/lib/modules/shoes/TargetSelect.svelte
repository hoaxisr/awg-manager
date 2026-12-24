<script lang="ts">
	// Направление правила: группа, туннель, «Напрямую» или «Заблокировать».
	import { m } from '$lib/i18n';
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import type { CoreTunnel, Model, ShoesState, Target } from './api';
	import { noTarget } from './model';
	import { titleOf, tunnelName, tunnelUse } from './view';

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
		return 'tunnel' in t ? `tunnel:${t.tunnel}` : `group:${t.group}`;
	};

	const ids = $derived.by(() => {
		const known =
			tunnels?.map((t) => t.id) ??
			[...model.rules.map((r) => r.target), model.fallback]
				.flatMap((t) => (typeof t === 'object' && 'tunnel' in t ? [t.tunnel] : []))
				.concat(model.groups.flatMap((g) => g.members));
		// Выбранный остаётся в списке, даже если туннель удалён.
		const own = typeof target === 'object' && 'tunnel' in target ? [target.tunnel] : [];
		return [...new Set([...known, ...own])].filter(Boolean);
	});

	function tunnelLabel(id: string): string {
		const name = tunnelName(id, tunnels);
		const use = tunnelUse(id, s, tunnels);
		if (use === 'stopped') return m.m_shoes_target_stopped({ name });
		return use === 'deleted' ? m.m_shoes_target_deleted({ name }) : name;
	}

	const choices = $derived<{ target: Target; label: string; group?: string }[]>([
		{ target: 'direct', label: m.m_shoes_target_direct() },
		{ target: 'block', label: m.m_shoes_target_block() },
		...model.groups.map((g) => ({ target: { group: g.tag }, label: titleOf(g), group: m.m_shoes_target_groups() })),
		...ids.map((id) => ({ target: { tunnel: id }, label: tunnelLabel(id), group: m.m_shoes_target_tunnels() })),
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
	placeholder={m.m_shoes_target_none()}
	fullWidth
	onchange={choose}
/>
