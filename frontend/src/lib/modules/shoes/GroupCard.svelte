<!-- Группа: как выбирает, её туннели и тот, через который она идёт сейчас. У группы «Вручную» его здесь и меняют. -->
<script lang="ts">
	import { Check, Pencil } from 'lucide-svelte';
	import { IconButton, StatusDot } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Group, Nodes, ShoesState } from './api';
	import { memberKey } from './model';
	import { engineKey, groupNow, titleOf, tunnelView } from './view';
	import { delayText, KINDS, USE_DOTS, useNote } from './words';

	interface Props {
		group: Group;
		state: ShoesState | null;
		nodes: Nodes | null;
		tunnels: CoreTunnel[] | null;
		/** Туннель меняется в другой группе: второй выбор до ответа не берётся. */
		waiting: boolean;
		/** Отказ сохранения. */
		error: string;
		/** Отказ выбора. */
		refusal: string;
		/** К ней пришли по ссылке: прокрутить и поставить фокус. */
		focused?: boolean;
		onopen: () => void;
		onchoose: (tunnel: string) => void;
	}

	let { group, state: s, nodes, tunnels, waiting, error, refusal, focused = false, onopen, onchoose }: Props = $props();

	const title = $derived(titleOf(group));
	const current = $derived(groupNow(group, s, nodes));
	/** Выбирать можно из того, что сейчас у движка: правки черновика он ещё не знает. */
	const choices = $derived(
		current.live && group.kind === 'selector' ? (nodes?.groups.find((n) => n.tag === group.tag)?.members.map((id) => engineKey(id, nodes)) ?? []) : [],
	);
	const rows = $derived(
		[...new Set([...group.members.map(memberKey), ...(current.tunnel ? [current.tunnel] : [])])].map((id) => {
			const tunnel = tunnelView(id, s, nodes, tunnels);
			return { ...tunnel, on: id === current.tunnel, note: useNote(tunnel.use, id) ?? delayText(tunnel.delayMs) };
		}),
	);
</script>

{#snippet line(row: (typeof rows)[number])}
	{@const variant = current.live ? USE_DOTS[row.use] : undefined}
	<span class="dot">{#if variant}<StatusDot {variant} />{/if}</span>
	<span class="name">{row.name}</span>
	{#if row.note}<small>{row.note}</small>{/if}
	<span class="check">{#if row.on}<Check size={16} aria-hidden="true" />{/if}</span>
{/snippet}

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<article class="group" aria-label={title} data-row tabindex={focused ? -1 : undefined} {@attach (el) => void (focused && (el.scrollIntoView?.({ block: 'center' }), el.focus({ preventScroll: true })))}>
	<header>
		<EntityIcon name={group.icon} size={40} />
		<div class="head">
			<strong>{title}</strong>
			<small>{KINDS[group.kind]()}</small>
		</div>
		<IconButton size="md" ariaLabel={m.m_shoes_group_edit({ title })} onclick={onopen}><Pencil aria-hidden="true" /></IconButton>
	</header>
	{#if error}<p class="bad">{error}</p>{/if}
	<ul>
		{#each rows as row (row.id)}
			<li aria-current={row.on ? 'true' : undefined}>
				{#if choices.includes(row.id)}
					<button type="button" class="row" class:on={row.on} aria-pressed={row.on} disabled={waiting} onclick={() => !row.on && onchoose(row.id)}>
						{@render line(row)}
					</button>
				{:else}
					<div class="row" class:on={row.on}>{@render line(row)}</div>
				{/if}
			</li>
		{/each}
	</ul>
	{#if refusal}<p class="bad" role="alert">{refusal}</p>{/if}
</article>

<style>
	.group:focus {
		outline: 2px solid var(--color-accent);
	}

	.group {
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		color: var(--color-text-primary);
		font-size: 14px;
		overflow-wrap: anywhere;
	}

	header {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 14px 10px 10px 14px;
	}

	.head {
		flex: 1;
		min-width: 0;
	}

	strong {
		display: block;
		font-size: 16px;
		font-weight: 500;
	}

	small {
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.bad {
		margin: 0;
		padding: 0 14px 10px;
		font-size: 13px;
		color: var(--color-error);
	}

	ul {
		margin: 0;
		padding: 0 6px 8px;
		list-style: none;
	}

	.row {
		display: flex;
		align-items: center;
		gap: 10px;
		width: 100%;
		min-height: 34px;
		padding: 7px 8px;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: inherit;
		font: inherit;
		text-align: left;
	}

	button.row {
		cursor: pointer;
	}

	button.row:hover:not(:disabled, .on) {
		background: var(--color-bg-hover);
	}

	button.row:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: -2px;
	}

	button.row:disabled {
		cursor: not-allowed;
	}

	/* Палец: мельче 40 px промахивается. */
	@media (pointer: coarse) {
		button.row {
			min-height: 40px;
		}
	}

	.on {
		background: var(--color-accent-tint);
	}

	.dot,
	.check {
		display: inline-flex;
		flex: none;
	}

	.dot {
		width: 8px;
	}

	.check {
		width: 16px;
		color: var(--color-accent);
	}

	.name {
		flex: 1;
		min-width: 0;
	}

	.row small {
		text-align: right;
	}
</style>
