<script lang="ts">
	// Группа туннелей: название, способ выбора, туннели и их порядок.
	import { tick, untrack } from 'svelte';
	import { ArrowDown, ArrowUp } from 'lucide-svelte';
	import { Checkbox, Dropdown, IconButton, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Group, Model, ShoesState } from './api';
	import EditDrawer from './EditDrawer.svelte';
	import { groupUsers, newTag } from './model';
	import Notice from './Notice.svelte';
	import { tunnelIds } from './view';
	import { KINDS, rulesText, tunnelLabel } from './words';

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

	const from = untrack(() => group);
	let title = $state(from?.title ?? '');
	let kind = $state<Group['kind']>(from?.kind ?? 'selector');
	let members = $state.raw(from?.members ?? []);
	/** Порядок строк: отмеченная остаётся на месте, двигают её стрелки. Новые туннели — в конце. */
	let order = $state.raw(from?.members ?? []);
	/** Из названия уже ушли: в недописанном ошибку не ищем. */
	let left = $state(false);
	let deleting = $state(false);

	const ids = $derived.by(() => {
		const known = tunnelIds(model, tunnels, members);
		return [...order.filter((id) => known.includes(id)), ...known.filter((id) => !order.includes(id))];
	});
	const chosen = $derived(ids.filter((id) => members.includes(id)));

	// Названия у группы могло и не быть: задана не здесь. Тогда его и не требуем.
	const named = $derived(title.trim() !== '' || (from !== null && from.title === undefined));
	const next = $derived<Group>({
		...(from ?? { tag: '' }),
		...(title.trim() === '' ? {} : { title: title.trim() }),
		kind,
		members: chosen,
	});
	const typed = $derived(
		title !== (from?.title ?? '') || kind !== (from?.kind ?? 'selector') || chosen.join() !== (from?.members ?? []).join(),
	);
	$effect(() => {
		touched = typed;
	});

	const users = $derived(from ? groupUsers(model, from.tag) : { rules: [], fallback: false });
	const used = $derived(users.rules.length > 0 || users.fallback);
	const places = $derived(
		[
			...(users.rules.length > 0 ? [rulesText(users.rules)] : []),
			...(users.fallback ? [m.m_shoes_quoted({ name: m.m_shoes_rule_rest() })] : []),
		].join(', '),
	);

	function done() {
		ondone(from ? next : { ...next, tag: newTag('group', model.groups.map((g) => g.tag)) });
	}

	function toggle(id: string, on: boolean) {
		// Строки не прыгают: порядок закрепляется тот, что на экране.
		order = ids;
		members = on ? [...members, id] : members.filter((x) => x !== id);
	}

	let list = $state<HTMLUListElement>();

	/** Фокус едет вместе со строкой; стрелка у края недоступна — остаётся соседняя. */
	async function move(i: number, by: -1 | 1) {
		const moved = [...ids];
		[moved[i], moved[i + by]] = [moved[i + by], moved[i]];
		order = moved;
		await tick();
		const [up, down] = list?.children[i + by]?.querySelectorAll<HTMLButtonElement>('.move button') ?? [];
		const [same, other] = by < 0 ? [up, down] : [down, up];
		(same.disabled ? other : same).focus();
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
	<Dropdown
		label={m.m_shoes_col_kind()}
		value={kind}
		options={(Object.keys(KINDS) as Group['kind'][]).map((value) => ({ value, label: KINDS[value]() }))}
		hint={HINTS[kind]()}
		onchange={(v) => (kind = v)}
		fullWidth
	/>
	<div>
		<h3>{m.m_shoes_target_tunnels()}</h3>
		<ul bind:this={list}>
			{#each ids as id, i (id)}
				{@const label = tunnelLabel(id, s, tunnels)}
				<li>
					<span class="pick"><Checkbox {label} checked={members.includes(id)} onchange={(on) => toggle(id, on)} /></span>
					<span class="move">
						<IconButton size="md" ariaLabel={m.m_shoes_member_up({ name: label })} disabled={i === 0} onclick={() => move(i, -1)}>
							<ArrowUp aria-hidden="true" />
						</IconButton>
						<IconButton
							size="md"
							ariaLabel={m.m_shoes_member_down({ name: label })}
							disabled={i === ids.length - 1}
							onclick={() => move(i, 1)}
						>
							<ArrowDown aria-hidden="true" />
						</IconButton>
					</span>
				</li>
			{/each}
		</ul>
		{#if tunnels?.length === 0}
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

	.move {
		white-space: nowrap;
	}
</style>
