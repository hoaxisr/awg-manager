<script lang="ts">
	// Направление правила: группа, туннель, подключение роутера, прокси, «Напрямую» или «Заблокировать». `tunnels` — все они.
	import { m } from '$lib/i18n';
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import type { CoreTunnel, Model, ShoesState, Target } from './api';
	import { memberKey, noTarget, proxyOf } from './model';
	import { choiceName, targetChoices, targetKey } from './targets';
	import { ifaceNote, tunnelUse } from './view';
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
		/** «Новая группа…» — действие, а не направление: в `onchange` не приходит. */
		onnewgroup: () => void;
	}

	let { target, model, state: s, tunnels, label, ariaLabel, plain = false, error, onchange, onnewgroup }: Props = $props();

	const own = $derived(typeof target === 'object' && !('group' in target) && !noTarget(target) ? memberKey(target) : null);
	const gone = $derived(own !== null && proxyOf(own) !== null && tunnelUse(own, s, tunnels) === 'deleted');

	const choices = $derived(targetChoices(model, tunnels, target));
	/** Ни одно направление таким ключом не называется, поэтому выбранным пункт не бывает. */
	const NEW_GROUP = 'new-group';
	const options = $derived.by(() => {
		const all: DropdownOption[] = choices.map((c) => ({ value: targetKey(c.target), label: choiceName(c, model) ?? tunnelLabel(c.id, s, tunnels), description: ifaceNote(c.id, tunnels), group: c.section }));
		// Последней строкой «Групп», а без групп — первой после «Напрямую» и «Заблокировать».
		const at = choices.filter((c) => !c.section || c.kind === 'group').length;
		all.splice(at, 0, { value: NEW_GROUP, label: m.m_shoes_target_group_new(), description: m.m_shoes_target_group_new_note(), group: m.m_shoes_target_groups() });
		return all;
	});

	function choose(key: string): void {
		if (key === NEW_GROUP) return onnewgroup();
		const choice = choices.find((c) => targetKey(c.target) === key);
		if (choice) onchange(choice.target);
	}
</script>

<Dropdown
	value={targetKey(target)}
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
