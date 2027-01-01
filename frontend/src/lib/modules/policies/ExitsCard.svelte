<!-- Выходы по порядку. Каждое действие — сразу запись полного списка. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import { Moved } from '$lib/components/routing/moved.svelte';
	import MoveButtons from '$lib/components/routing/MoveButtons.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Badge, Button, ConfirmModal, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import AddExitDrawer from './AddExitDrawer.svelte';
	import { codeOf, type Writes } from './state.svelte';
	import type { Policy, State } from './types';
	import { connectionOf, count, exitDot, exitNote, exitTitle, segmentNames } from './words';

	let { policy, state: data, writes }: { policy: Policy; state: State; writes: Writes } = $props();

	const readonly = $derived(!policy.standard);
	const ids = $derived(policy.exits.map((e) => e.interface));
	let adding = $state(false);
	/** Список без выходов ждёт согласия. */
	let last = $state(false);
	let body = $state<HTMLDivElement>();
	const moved = new Moved<string>();

	async function move(from: number, by: -1 | 1) {
		const next = [...ids];
		const [id] = next.splice(from, 1);
		next.splice(from + by, 0, id);
		await moved.after(writes.edit(policy, { exits: next }), () => ids, id, from + by, () => body?.querySelector(`[data-exit="${CSS.escape(id)}"]`), by);
	}

	async function write(exits: string[], empty?: true) {
		// Туннель вернулся или роутер узнал о новом устройстве — о согласии спрашивает ядро.
		if (!(await writes.edit(policy, { exits, ...(empty && { empty }) })) && codeOf(writes.request.error) === 'policies.last_exit') {
			writes.request.error = null;
			last = true;
		}
	}

	function remove(id: string) {
		const exits = ids.filter((x) => x !== id);
		if (exits.length === 0 && (policy.devices.length > 0 || policy.segments.length > 0)) last = true;
		else void write(exits);
	}

	const stranded = $derived([...(policy.devices.length ? [count(policy.devices.length)] : []), ...segmentNames(data, policy)].join(', '));
</script>

<PageCard id="exits" title={m.m_policies_exits()} desc={readonly ? undefined : m.m_policies_exits_desc()}>
	{#snippet actions()}
		{#if !readonly}<Button size="md" onclick={() => (adding = true)}>{m.m_policies_add_exit()}</Button>{/if}
	{/snippet}
	<div bind:this={body}>
		{#each policy.exits as exit, i (exit.interface)}
			{@const c = connectionOf(data, exit.interface)}
			{@const title = exitTitle(data, exit.interface)}
			<div data-exit={exit.interface}>
				<CardRow {title} wrap>
					{#snippet lead()}
						<span class="lead">
							<span class="num">{i + 1}</span>
							{#if !readonly}
								<MoveButtons
									up={m.m_policies_up({ name: title })}
									down={m.m_policies_down({ name: title })}
									first={i === 0}
									last={i === policy.exits.length - 1}
									disabled={writes.request.busy}
									onmove={(by) => void move(i, by)}
								/>
							{/if}
							<StatusDot variant={exitDot(c, exit.held)} />
						</span>
					{/snippet}
					{#snippet name()}
						<span>{title}</span>
						{#if exit.held}<Badge variant="warning">{m.m_policies_held()}</Badge>{/if}
					{/snippet}
					{#snippet below()}
						<small>{exitNote(c, exit)}{#if c?.owner.kind === 'tunnel'}{' · '}<a href="/tunnels/{encodeURIComponent(c.owner.id)}">{m.m_policies_open()}</a>{/if}</small>
					{/snippet}
					{#if !readonly}
						<Button variant="link" ariaLabel={m.m_policies_remove_exit({ name: title })} disabled={writes.request.busy} onclick={() => remove(exit.interface)}>
							{m.m_policies_remove()}
						</Button>
					{/if}
				</CardRow>
			</div>
		{:else}
			<p class="kv-muted">{readonly ? m.m_policies_no_exits() : m.m_policies_exits_empty()}</p>
		{/each}
	</div>
	<p class="sr-only" aria-live="polite">{moved.at ? m.m_policies_moved(moved.at) : ''}</p>
	{#if readonly}<p class="kv-desc">{m.m_policies_foreign_hint()}</p>{/if}
</PageCard>

{#if adding}
	<AddExitDrawer {policy} state={data} {writes} onclose={() => (adding = false)} />
{/if}

<ConfirmModal
	open={last}
	title={m.m_policies_last_title()}
	message={m.m_policies_last_text({ name: policy.title, who: stranded })}
	confirmLabel={m.m_policies_remove()}
	busy={writes.request.busy}
	onConfirm={async () => {
		await write([], true);
		last = false;
	}}
	onClose={() => (last = false)}
/>

<style>
	.lead {
		display: inline-flex;
		align-items: center;
		gap: 10px;
	}

	.num {
		min-width: 14px;
		color: var(--color-text-muted);
		text-align: center;
	}

	@media (max-width: 560px) {
		.num {
			display: none;
		}
	}
</style>
