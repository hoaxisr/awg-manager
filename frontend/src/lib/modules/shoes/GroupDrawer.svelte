<script lang="ts">
	// Группа: название, способ выбора, участники и их порядок.
	import { tick, untrack } from 'svelte';
	import { Checkbox, Dropdown, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import IconPicker from '$lib/components/routing/IconPicker.svelte';
	import MoveButtons, { focusMoved } from '$lib/components/routing/MoveButtons.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import type { CoreTunnel, Group, Model, ShoesState } from './api';
	import { SET_ICONS } from './icons';
	import { groupUsers, kindOf, memberKey, memberOf, newTag, proxyOf, type MemberKind } from './model';
	import { inSections } from './targets';
	import { ifaceNote, tunnelIds, tunnelUse } from './view';
	import { KINDS, placesText, tunnelLabel } from './words';

	interface Props {
		/** `null` — новая. */
		group: Group | null;
		model: Model;
		state: ShoesState | null;
		tunnels: CoreTunnel[] | null;
		/** Идёт сохранение: черновик правок не принимает. */
		busy?: boolean;
		touched?: boolean;
		ondone: (g: Group) => void;
		onclose: () => void;
		ondelete: () => void;
	}

	let { group, model, state: s, tunnels, busy = false, touched = $bindable(false), ondone, onclose, ondelete }: Props = $props();

	const HINTS: Record<Group['kind'], () => string> = {
		selector: m.m_shoes_kind_selector_hint,
		urlTest: m.m_shoes_kind_url_test_hint,
		fallback: m.m_shoes_kind_fallback_hint,
	};

	/** Список один, ради порядка: чем участник не туннель, сказано у него самого. */
	const MARKS: Partial<Record<MemberKind, () => string>> = { iface: m.m_shoes_iface_mark, proxy: m.m_shoes_proxy_mark };

	const from = untrack(() => group);
	let title = $state(from?.title ?? '');
	let icon = $state(from?.icon);
	let kind = $state<Group['kind']>(from?.kind ?? 'selector');
	const before = from?.members.map(memberKey) ?? [];
	let members = $state.raw(before);
	/** Порядок строк: отмеченная остаётся на месте, двигают её стрелки. Новые — в конце. */
	let order = $state.raw(before);
	/** Из названия уже ушли: в недописанном ошибку не ищем. */
	let left = $state(false);
	let deleting = $state(false);

	const ids = $derived.by(() => {
		const known = tunnelIds(model, tunnels, members);
		return [...order.filter((id) => known.includes(id)), ...inSections(known.filter((id) => !order.includes(id))).map((x) => x.id)];
	});
	const chosen = $derived(ids.filter((id) => members.includes(id)));
	const kinds = $derived(new Set(ids.map(kindOf)));
	const gone = $derived(chosen.some((id) => proxyOf(id) !== null && tunnelUse(id, s, tunnels) === 'deleted'));

	// Названия у группы могло и не быть: задана не здесь. Тогда его и не требуем.
	const named = $derived(title.trim() !== '' || (from !== null && from.title === undefined));
	const next = $derived<Group>({
		...(from ?? { tag: '' }),
		...(title.trim() === '' ? {} : { title: title.trim() }),
		...(icon === undefined ? {} : { icon }),
		kind,
		members: chosen.map(memberOf),
	});
	const typed = $derived(
		title !== (from?.title ?? '') ||
			icon !== from?.icon ||
			kind !== (from?.kind ?? 'selector') ||
			chosen.join() !== before.join(),
	);
	$effect(() => {
		touched = typed;
	});

	const users = $derived(from ? groupUsers(model, from.tag) : { rules: [], fallback: false });
	const used = $derived(users.rules.length > 0 || users.fallback);
	const places = $derived(placesText(model, users));

	function done() {
		ondone(from ? next : { ...next, tag: newTag('group', model.groups.map((g) => g.tag)) });
	}

	function toggle(id: string, on: boolean) {
		// Строки не прыгают: порядок закрепляется тот, что на экране.
		order = ids;
		members = on ? [...members, id] : members.filter((x) => x !== id);
	}

	let list = $state<HTMLUListElement>();

	async function move(i: number, by: -1 | 1) {
		const moved = [...ids];
		[moved[i], moved[i + by]] = [moved[i + by], moved[i]];
		order = moved;
		await tick();
		focusMoved(list?.children[i + by], by);
	}
</script>

<EditDrawer
	title={from ? m.m_shoes_group_title() : m.m_shoes_group_new()}
	ready={named && chosen.length > 0 && !busy}
	touched={typed}
	ondone={done}
	{onclose}
	ondelete={from && !busy ? () => (used ? (deleting = true) : ondelete()) : undefined}
	note={deleting && used ? usedNote : undefined}
>
	<IconPicker value={icon} extra={SET_ICONS} onchange={(name) => (icon = name)}>
		<Input
			label={m.m_shoes_name()}
			value={title}
			placeholder={from && from.title === undefined ? from.tag : undefined}
			maxlength={64}
			autofocus={from === null}
			error={left && !named ? m.m_shoes_field_title() : undefined}
			oninput={(v) => (title = v)}
			onblur={() => (left = true)}
			fullWidth
		/>
	</IconPicker>
	<Dropdown
		label={m.m_shoes_col_kind()}
		value={kind}
		options={(Object.keys(KINDS) as Group['kind'][]).map((value) => ({ value, label: KINDS[value]() }))}
		hint={HINTS[kind]()}
		onchange={(v) => (kind = v)}
		fullWidth
	/>
	<div>
		<h3>{kinds.has('iface') ? m.m_shoes_group_members_all() : kinds.has('proxy') ? m.m_shoes_group_members() : m.m_shoes_target_tunnels()}</h3>
		<ul bind:this={list}>
			{#each ids as id, i (id)}
				{@const label = tunnelLabel(id, s, tunnels)}
				{@const second = ifaceNote(id, tunnels)}
				{#snippet iface()}{second}{/snippet}
				<li>
					<span class="pick"><Checkbox {label} note={second ? iface : undefined} checked={members.includes(id)} onchange={(on) => toggle(id, on)} /></span>
					{#if MARKS[kindOf(id)]}<small>{MARKS[kindOf(id)]!()}</small>{/if}
					<MoveButtons
						up={m.m_shoes_member_up({ name: label })}
						down={m.m_shoes_member_down({ name: label })}
						first={i === 0}
						last={i === ids.length - 1}
						onmove={(by) => move(i, by)}
					/>
				</li>
			{/each}
		</ul>
		{#if gone}<Notice tone="warn" text={m.m_shoes_proxy_member_gone()}>{m.m_shoes_proxy_member_gone_title()}</Notice>{/if}
		{#if tunnels?.every((t) => kindOf(t.id) !== 'tunnel')}
			<div class="kv-links"><a href="/tunnels">{m.m_shoes_tunnel_create()}</a></div>
		{/if}
	</div>
</EditDrawer>

{#snippet usedNote()}
	<div role="status">
		<Notice tone="warn" text={m.m_shoes_group_used_text()}>{m.m_shoes_group_used({ places })}</Notice>
	</div>
{/snippet}

<style>
	h3 {
		margin: 0 0 4px;
		font-size: 15px;
		font-weight: 500;
	}

	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}

	li {
		display: flex;
		align-items: center;
		gap: 8px;
	}

	.pick {
		flex: 1;
		min-width: 0;
	}

	small {
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
