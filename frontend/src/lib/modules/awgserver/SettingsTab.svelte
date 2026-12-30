<!-- Закладка «Настройки»: поля черновика; сохраняет их полоса внизу страницы. -->
<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import { goto } from '$app/navigation';
	import { Button, Checkbox, ConfirmModal, Dropdown, Input } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { notifyDeleteFailure, reasonText } from '$lib/utils/failure';
	import { getOptions } from './api';
	import { segmentsOf } from './changes';
	import type { ServerDraft } from './draft.svelte';
	import RoutingRow from './RoutingRow.svelte';
	import { serverReason } from './serverState';
	import type { ServerNat, ServerOptions, ServerView } from './types';

	let { server, draft }: { server: ServerView; draft: ServerDraft } = $props();

	let options = $state.raw<ServerOptions>();
	let refused = $state('');
	let deleting = $state(false);

	onMount(async () => {
		try {
			options = await getOptions();
		} catch (e) {
			refused = reasonText(e);
		}
	});

	const form = $derived(draft.form!);
	const chosen = $derived(segmentsOf(form.segments));
	/** Выбранный, но пропавший с роутера, тоже виден: иначе его не снять. */
	const segments = $derived([
		...(options?.segments ?? []).map((s) => ({ id: s.id, label: `${s.name} · ${s.subnet}` })),
		...chosen.filter((id) => !options?.segments.some((s) => s.id === id)).map((id) => ({ id, label: id })),
	]);
	const policies = $derived([
		{ value: '', label: m.m_awgserver_policy_none() },
		...(options?.policies ?? []).map((p) => ({ value: p.id, label: p.name })),
		...(form.policy && !options?.policies.some((p) => p.id === form.policy) ? [{ value: form.policy, label: form.policy }] : []),
	]);
	const policyHint = $derived(serverReason(options?.policiesReason) ?? (refused || undefined));
	const nats: { value: ServerNat; label: string; description: string }[] = $derived([
		{ value: 'full', label: m.m_awgserver_nat_full(), description: m.m_awgserver_nat_full_desc() },
		{ value: 'internet-only', label: m.m_awgserver_nat_internet(), description: m.m_awgserver_nat_internet_desc() },
		{ value: 'none', label: m.m_awgserver_nat_none(), description: m.m_awgserver_nat_none_desc() },
	]);

	function segment(id: string, on: boolean) {
		form.segments = (on ? [...chosen, id] : chosen.filter((s) => s !== id)).join(' ');
	}

	async function remove() {
		const removed = await draft.remove();
		deleting = false;
		if (removed) await goto('/servers/wireguard');
		else notifyDeleteFailure(server.name, draft.removing.error);
	}
</script>

{#snippet line(label: string, field: Snippet)}
	<div class="line">
		<span>{label}</span>
		<div class="field">{@render field()}</div>
	</div>
{/snippet}

{#snippet dns()}
	<Dropdown
		label="DNS"
		value={form.dnsOwn ? 'own' : 'router'}
		options={[
			{
				value: 'router',
				label: options?.routerDns ? m.m_awgserver_dns_router_at({ address: options.routerDns }) : m.m_awgserver_dns_router(),
			},
			{ value: 'own', label: m.m_awgserver_dns_own() },
		]}
		hint={form.dnsOwn ? undefined : m.m_awgserver_dns_router_hint()}
		onchange={(v) => (form.dnsOwn = v === 'own')}
		fullWidth
	/>
	{#if form.dnsOwn}
		<Input label={m.m_awgserver_dns_field()} hint={m.m_awgserver_dns_own_hint()} bind:value={form.dns} spellcheck={false} fullWidth />
	{/if}
{/snippet}

{#snippet endpoint()}
	<Input
		label={m.m_awgserver_address()}
		hint={options?.endpointHost && !form.endpointHost ? m.m_awgserver_endpoint_auto({ host: options.endpointHost }) : undefined}
		bind:value={form.endpointHost}
		spellcheck={false}
		fullWidth
	/>
{/snippet}

{#snippet nat()}
	<Dropdown label={m.m_awgserver_nat_label()} bind:value={form.nat} options={nats} fullWidth />
{/snippet}

{#snippet lan()}
	{#each segments as s (s.id)}
		<Checkbox label={s.label} checked={chosen.includes(s.id)} onchange={(on) => segment(s.id, on)} />
	{:else}
		<span class="muted">{refused || (options ? m.m_awgserver_no_segments() : m.m_awgserver_conf_loading())}</span>
	{/each}
{/snippet}

{#snippet policy()}
	<Dropdown label={m.m_awgserver_policy()} bind:value={form.policy} options={policies} hint={policyHint} fullWidth />
{/snippet}

{#snippet name()}
	<Input label={m.m_awgserver_name()} bind:value={form.name} fullWidth />
{/snippet}

{#snippet net()}
	<Input
		label={m.m_awgserver_net_field()}
		hint={m.m_awgserver_net_hint()}
		error={draft.outside ?? (draft.ready ? undefined : m.m_awgserver_net_invalid())}
		bind:value={form.net}
		oninput={() => (draft.saving.error = null)}
		spellcheck={false}
		fullWidth
	/>
{/snippet}

{#snippet port()}
	<Input label={m.m_awgserver_port()} type="number" min="1" max="65535" bind:value={form.port} fullWidth />
{/snippet}

{#snippet mtu()}
	<Input label="MTU" type="number" min="1280" max="1500" bind:value={form.mtu} fullWidth />
{/snippet}

<section>
	<h2>{m.m_awgserver_routing()}</h2>
	<div class="routing"><RoutingRow {server} routerDns={options?.routerDns} /></div>
</section>
<!-- Пока идёт сохранение, правки не принимаются. -->
<div inert={draft.saving.busy}>
	<section>
		<h2>{m.m_awgserver_to_clients()}</h2>
		{@render line(m.m_awgserver_dns_clients(), dns)}
		{@render line(m.m_awgserver_endpoint(), endpoint)}
	</section>
	<section>
		<h2>{m.m_awgserver_access()}</h2>
		{@render line(m.m_awgserver_nat(), nat)}
		{@render line(m.m_awgserver_segments(), lan)}
		{@render line(m.m_awgserver_policy_line(), policy)}
	</section>
	<section>
		<h2>{m.m_awgserver_col_server()}</h2>
		{@render line(m.m_awgserver_name(), name)}
		{@render line(m.m_awgserver_net_line(), net)}
		{@render line(m.m_awgserver_port(), port)}
		{@render line('MTU', mtu)}
	</section>
</div>
{#if refused}<Plate tone="warn">{m.m_awgserver_options_failed({ reason: refused })}</Plate>{/if}
<Button variant="danger" size="md" onclick={() => (deleting = true)}>{m.m_awgserver_delete_server()}</Button>

<ConfirmModal
	open={deleting}
	title={m.m_awgserver_delete_server_title({ name: server.name })}
	message={m.m_awgserver_delete_server_text({ count: server.peers.length })}
	busy={draft.removing.busy}
	onConfirm={remove}
	onClose={() => (deleting = false)}
/>

<style>
	section {
		margin-bottom: 24px;
	}

	h2 {
		margin: 0 0 8px;
		font-size: 14px;
		font-weight: 500;
	}

	.routing :global(.ui-plate) {
		margin-top: 0;
	}

	.line {
		display: grid;
		grid-template-columns: 220px minmax(0, 524px);
		align-items: center;
		column-gap: 16px;
		margin-bottom: 10px;
		font-size: 14px;
	}

	.field {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 8px;
		min-width: 0;
	}

	.field > :global(.field) {
		align-self: stretch;
	}

	.muted {
		color: var(--color-text-muted);
	}

	@media (max-width: 600px) {
		.line {
			grid-template-columns: minmax(0, 1fr);
			row-gap: 4px;
		}
	}
</style>
