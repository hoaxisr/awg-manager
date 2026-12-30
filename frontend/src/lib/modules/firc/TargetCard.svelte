<!-- «Куда направить»: что делать с сайтами группы и через какие туннели по порядку. -->
<script lang="ts">
	import { tick } from 'svelte';
	import { X } from 'lucide-svelte';
	import MoveButtons, { focusMoved } from '$lib/components/routing/MoveButtons.svelte';
	import { Button, Dropdown, IconButton, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import { onBackup } from './groupHead';
	import type { GroupEdit } from './groupsApi';
	import type { Group } from './groupTypes';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { addTunnel, canAddTunnel, KINDS, kindOf, moveTunnel, removeTunnel, replaceTunnel, tunnelLines, tunnelOptions, tunnelsOf, withKind, type Kind } from './targetChoice';
	import { BLOCK_NOTES, type TargetContext } from './targets';

	interface Props {
		/** С правками. */
		group: Group;
		saved: Group;
		/** Названия туннелей и интерфейсов. */
		names: TargetContext;
		/** Часы роутера, мс. */
		now: number;
		readonly: boolean;
		/** Группу возвращают на основной туннель. */
		returning: boolean;
		problem?: string;
		onedit: (change: GroupEdit) => void;
		onreturn: () => void;
	}

	let { group, saved, names, now, readonly, returning, problem, onedit, onreturn }: Props = $props();

	const TEXTS: Record<Kind, { label: () => string; about?: () => string }> = {
		tunnels: { label: m.m_firc_target_tunnels },
		block: { label: m.m_firc_target_block, about: m.m_firc_target_block_hint },
		hosts: { label: m.m_firc_target_hosts, about: m.m_firc_target_hosts_hint },
		dns: { label: m.m_firc_target_dns, about: m.m_firc_target_dns_hint },
		blackhole: { label: m.m_firc_target_blackhole, about: m.m_firc_target_blackhole_hint },
	};
	const BLOCKS = ['null', 'nxdomain', 'refused'] as const;

	const kind = $derived(kindOf(group));
	const ids = $derived(kind === 'tunnels' ? tunnelsOf(group) : []);
	const lines = $derived(tunnelLines(ids, saved, names, now / 1000));
	const mainDead = $derived(saved.interfaces?.find((i) => i.name === tunnelsOf(saved)[0])?.state === 'dead');
	/** Порядок в черновике другой — возвращаться некуда, а мёртвый основной `fircd` не возьмёт. */
	const returnable = $derived(onBackup(saved) && !mainDead && ids.join() === tunnelsOf(saved).join());

	let rows = $state<HTMLElement>();
	const edit = (list: string[]) => onedit({ interface: list });

	async function move(i: number, by: -1 | 1) {
		edit(moveTunnel(ids, i, by));
		await tick();
		focusMoved(rows?.children[i + by], by);
	}

	async function replace(i: number, next: string) {
		edit(replaceTunnel(ids, ids[i], next));
		await tick();
		// Строка новая, а фокус был в прежней.
		rows?.children[i]?.querySelector('button')?.focus();
	}
</script>

<PageCard id="target" title={m.m_firc_card_target()} help={ids.length > 1 ? m.m_firc_target_backup_help() : undefined} {problem}>
	<div class="field">
		<Dropdown
			label={m.m_firc_target_kind()}
			value={kind}
			options={KINDS.map((value) => ({ value, label: TEXTS[value].label(), description: TEXTS[value].about?.() }))}
			disabled={readonly}
			onchange={(next) => onedit(withKind(group, saved, next))}
			fullWidth
		/>
	</div>
	{#if kind === 'block'}
		<div class="field">
			<Dropdown
				label={m.m_firc_block_answer()}
				help={m.m_firc_block_answer_help()}
				value={group.block ?? 'null'}
				options={BLOCKS.map((value) => ({ value, label: BLOCK_NOTES[value]() }))}
				disabled={readonly}
				onchange={(block) => onedit({ block })}
				fullWidth
			/>
		</div>
	{:else if kind === 'tunnels'}
		<div bind:this={rows}>
			{#each lines as line, i (line.id)}
				{#snippet change()}
					<Dropdown
						plain
						ariaLabel={m.m_firc_tunnel_change()}
						value={line.id}
						actionLabel={line.title}
						placeholder={line.title}
						options={tunnelOptions(names, ids.filter((id) => id !== line.id))}
						onchange={(next) => void replace(i, next)}
					/>
				{/snippet}
				<CardRow title={line.title} note={line.note} name={readonly ? undefined : change}>
					{#snippet lead()}<StatusDot variant={line.dot} />{/snippet}
					{#if !readonly && lines.length > 1}
						<span class="tools">
							<MoveButtons
								up={m.m_firc_tunnel_up({ name: line.title })}
								down={m.m_firc_tunnel_down({ name: line.title })}
								first={i === 0}
								last={i === lines.length - 1}
								onmove={(by) => void move(i, by)}
							/>
							<IconButton size="md" ariaLabel={m.m_firc_tunnel_remove({ name: line.title })} onclick={() => edit(removeTunnel(ids, line.id))}>
								<X aria-hidden="true" />
							</IconButton>
						</span>
					{/if}
				</CardRow>
			{/each}
		</div>
		{#if !readonly}
			<div class="kv-links">
				{#if canAddTunnel(ids)}
					<!-- Выбранное уходит в строки: поле каждый раз новое. -->
					{#key ids.join()}
						{@const text = ids.length ? m.m_firc_tunnel_add() : m.m_firc_tunnel_pick()}
						<Dropdown plain actionLabel={text} placeholder={text} options={tunnelOptions(names, ids)} onchange={(id) => edit(addTunnel(ids, id))} />
					{/key}
				{/if}
				{#if returnable}
					<Button variant="link" disabled={returning} onclick={onreturn}>{m.m_firc_move_up()}</Button>
				{/if}
			</div>
		{/if}
	{/if}
</PageCard>

<style>
	.field {
		margin: 16px 0 12px;
	}

	.tools {
		display: inline-flex;
		white-space: nowrap;
	}
</style>
