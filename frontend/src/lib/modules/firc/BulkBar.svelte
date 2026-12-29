<!-- «Выбрано: N»: что сделать с отмеченными группами, и окна этих действий. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import AudienceDrawer from '$lib/components/routing/AudienceDrawer.svelte';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, ConfirmModal, Dropdown } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { devicesOf, policiesOf, selectorOf } from './audienceData';
	import { applyBulk, type BulkResult, type Change } from './bulk';
	import { errorView } from './errors';
	import GroupDnsFields from './GroupDnsFields.svelte';
	import type { GroupsStore } from './groups.svelte';
	import { listHosts, listPolicies } from './groupsApi';
	import type { Group, GroupResolve } from './groupTypes';
	import { kindOf, simpleTargets, withKind, type Kind } from './targetChoice';

	interface Props {
		store: GroupsStore;
		ids: string[];
		ondone: () => void;
	}

	let { store, ids, ondone }: Props = $props();

	const hosts = new Loaded(listHosts);
	const policies = new Loaded(listPolicies);
	onMount(() => void Promise.all([hosts.reload(), policies.reload()]));

	let open = $state<'target' | 'devices' | 'dns' | 'delete' | null>(null);
	let result = $state.raw<BulkResult | null>(null);
	const busy = $derived(store.pending.has('bulk'));
	const off = $derived(busy || ids.length === 0);
	const names = $derived((store.groups ?? []).filter((g) => ids.includes(g.id)).map((g) => g.name || m.m_firc_group_unnamed()));
	const failure = $derived(result?.failed.length ? errorView(result.failed[0].error) : null);

	async function apply(change: Change) {
		open = null;
		result = null;
		await store.bulk(async () => (result = await applyBulk(ids, change)));
	}

	let target = $state('');
	const targets = $derived(simpleTargets(store));
	function direct() {
		const chosen = target;
		const kind: Kind = chosen === 'block' || chosen === 'blackhole' ? chosen : 'tunnels';
		void apply((group) => ({ ...withKind(group, group, kind), interface: chosen }));
	}

	/** Выбор DNS для всех разом: заготовка вида «через туннель». */
	const BLANK: Group = { id: '', name: '', interface: '', enable: true };
	let resolve = $state.raw<GroupResolve | undefined>(undefined);
	const blank = $derived({ ...BLANK, resolve });
	const setDns = () => {
		const chosen = resolve ?? { tunnel: true, server: '', fallback: true };
		void apply((group) => (['tunnels', 'dns'].includes(kindOf(group)) ? { resolve: chosen } : null));
	};

	function show(window: NonNullable<typeof open>) {
		target = '';
		resolve = undefined;
		open = window;
	}
</script>

<div class="bulk" role="group" aria-label={m.m_firc_bulk_chosen({ count: ids.length })}>
	<b>{m.m_firc_bulk_chosen({ count: ids.length })}</b>
	<Button variant="link" disabled={off} onclick={() => void apply(() => ({ enable: true }))}>{m.m_firc_bulk_on()}</Button>
	<Button variant="link" disabled={off} onclick={() => void apply(() => ({ enable: false }))}>{m.m_firc_bulk_off()}</Button>
	<Button variant="link" disabled={off} onclick={() => show('target')}>{m.m_firc_card_target()}</Button>
	<Button variant="link" disabled={off} onclick={() => show('devices')}>{m.audience_title()}</Button>
	<Button variant="link" disabled={off} onclick={() => show('dns')}>DNS</Button>
	<Button variant="link" class="kv-link-danger" disabled={off} onclick={() => show('delete')}>{m.common_delete()}</Button>
	<span class="done"><Button size="md" loading={busy} disabled={busy} onclick={ondone}>{m.common_done()}</Button></span>
	{#if failure}
		<div class="said">
			<Notice tone="error" details={failure.details}>{m.m_firc_bulk_failed({ names: result!.failed.map((f) => f.name).join(', ') })}</Notice>
		</div>
	{/if}
	{#if result?.skipped.length}
		<div class="said"><Notice tone="warn">{m.m_firc_bulk_skipped({ names: result.skipped.join(', ') })}</Notice></div>
	{/if}
</div>

{#if open === 'target'}
	<EditDrawer title={m.m_firc_card_target()} ready={target !== ''} touched={target !== ''} ondone={direct} onclose={() => (open = null)}>
		<Dropdown
			label={m.m_firc_card_target()}
			value={target}
			options={targets}
			placeholder={m.m_firc_tunnel_pick()}
			hint={m.m_firc_bulk_replaces()}
			onchange={(v) => (target = String(v))}
			fullWidth
		/>
	</EditDrawer>
{:else if open === 'dns'}
	<EditDrawer title={m.m_firc_card_dns()} ready touched={resolve !== undefined} ondone={setDns} onclose={() => (open = null)}>
		<GroupDnsFields group={blank} saved={BLANK} onedit={(change) => (resolve = change.resolve)} />
	</EditDrawer>
{/if}

<AudienceDrawer
	open={open === 'devices'}
	value={{ mode: 'all', entries: [] }}
	devices={hosts.data ? devicesOf(hosts.data) : []}
	policies={policiesOf(policies.data ?? [])}
	onsave={(audience) => void apply(() => ({ devices: selectorOf(audience) }))}
	onclose={() => (open = null)}
/>

<ConfirmModal
	open={open === 'delete'}
	title={m.m_firc_bulk_delete_title({ count: ids.length })}
	message={names.join(', ')}
	confirmLabel={m.common_delete()}
	onConfirm={() => void apply(() => 'delete')}
	onClose={() => (open = null)}
/>

<style>
	.bulk {
		position: sticky;
		bottom: 12px;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 16px;
		margin-top: 12px;
		padding: 12px 16px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		font-size: 14px;
	}

	.done {
		margin-left: auto;
	}

	.said {
		flex-basis: 100%;
	}
</style>
