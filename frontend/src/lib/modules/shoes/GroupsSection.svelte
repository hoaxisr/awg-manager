<script lang="ts">
	// Группы туннелей: как выбирается туннель и какой выбран сейчас.
	import { Button, Dropdown, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Group, Model, Nodes, ShoesState } from './api';
	import { errorText } from './errors';
	import SectionTable from './SectionTable.svelte';
	import { targetView, titleOf, tunnelName, tunnelUse, type TunnelView } from './view';
	import { KINDS } from './words';

	interface Props {
		model: Model;
		state: ShoesState | null;
		nodes: Nodes | null;
		tunnels: CoreTunnel[] | null;
		/** Группа, в которой туннель меняется прямо сейчас. */
		choosing: string | null;
		chooseError: { group: string; error: unknown } | null;
		/** Отказ сохранения: строка и слова. */
		error?: { index: number; text: string } | null;
		/** `null` — новая. */
		onopen: (tag: string | null) => void;
		onchoose: (group: string, tunnel: string) => void;
	}

	let { model, state: s, nodes, tunnels, choosing, chooseError, error = null, onopen, onchoose }: Props = $props();

	function nowOf(g: Group): { now: TunnelView | null; live: boolean } {
		const t = targetView({ group: g.tag }, model, s, nodes, tunnels);
		return t.kind === 'group' ? t : { now: null, live: false };
	}

	const NOTES = { stopped: m.m_shoes_tunnel_stopped, deleted: m.m_shoes_tunnel_deleted };

	function note(id: string, delayMs: number | null): string {
		const use = tunnelUse(id, s, tunnels);
		if (use === 'stopped' || use === 'deleted') return NOTES[use]();
		return delayMs === null ? '' : m.m_shoes_delay({ ms: delayMs });
	}

	/** Выбирать можно из того, что сейчас у движка: правки черновика он ещё не знает. */
	const choices = (tag: string) =>
		(nodes?.groups.find((n) => n.tag === tag)?.members ?? []).map((id) => ({
			value: id,
			label: tunnelName(id, tunnels),
			description: note(id, nodes?.tunnels.find((t) => t.id === id)?.delayMs ?? null) || undefined,
		}));

	const refusal = (tag: string) => (chooseError?.group === tag ? errorText(chooseError.error, 'select') : '');
</script>

<SectionTable id="shoes-group" columns={[m.m_shoes_col_group(), m.m_shoes_col_kind(), m.m_shoes_col_now()]} empty={model.groups.length === 0}>
	{#each model.groups as g, i (g.tag)}
		{@const { now, live } = nowOf(g)}
		{@const said = now ? note(now.id, live ? now.delayMs : null) : ''}
		<tr>
			<td class="main">
				<button type="button" class="kv-link" onclick={() => onopen(g.tag)}>{titleOf(g)}</button>
				<small>{g.members.map((id) => tunnelName(id, tunnels)).join(', ')}</small>
				{#if error?.index === i}<small class="bad">{error.text}</small>{/if}
			</td>
			<td><span class="phone">{m.m_shoes_col_kind()}:</span> {KINDS[g.kind]()}</td>
			<td>
				<span class="phone">{m.m_shoes_col_now()}:</span>
				{#if now}
					<div class="now">
						{#if live && now.use !== 'unknown'}
							<StatusDot variant={now.use === 'ok' ? 'success' : 'error'} />
						{/if}
						<span>{now.name}</span>
						{#if live && g.kind === 'selector'}
							<!-- У меняющейся группы кнопка остаётся: с отключённой ушёл бы фокус. Второй выбор до ответа не берётся. -->
							<Dropdown
								plain
								actionLabel={m.m_shoes_change()}
								ariaLabel={m.m_shoes_change_in({ title: titleOf(g) })}
								value={now.id}
								options={choices(g.tag)}
								disabled={choosing !== null && choosing !== g.tag}
								onchange={(id) => onchoose(g.tag, id)}
							/>
						{/if}
					</div>
					{#if said}<small>{said}</small>{/if}
				{:else}
					—
				{/if}
				{#if refusal(g.tag)}<small class="bad" role="alert">{refusal(g.tag)}</small>{/if}
			</td>
		</tr>
	{/each}
	{#snippet actions()}
		<Button size="md" onclick={() => onopen(null)}>{m.m_shoes_group_add()}</Button>
	{/snippet}
</SectionTable>

<style>
	.now {
		display: flex;
		align-items: center;
		gap: 8px;
	}
</style>
