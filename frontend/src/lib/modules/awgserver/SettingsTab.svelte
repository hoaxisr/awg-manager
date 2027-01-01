<!-- Закладка «Настройки»: поля черновика; сохраняет их полоса внизу страницы. -->
<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import { Button, Checkbox, Dropdown, FormToggle, Input } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { reasonText } from '$lib/utils/failure';
	import { getOptions } from './api';
	import { segmentsOf } from './changes';
	import type { ServerDraft } from './draft.svelte';
	import { errorAt } from './fields';
	import LeaveServerModal from './LeaveServerModal.svelte';
	import RoutingRow from './RoutingRow.svelte';
	import ServerField from './ServerField.svelte';
	import { serverReason } from './serverState';
	import type { ServerNat, ServerOptions, ServerView } from './types';

	let { server, draft }: { server: ServerView; draft: ServerDraft } = $props();

	let options = $state.raw<ServerOptions>();
	let refused = $state('');
	/** Окно «удалить» или «вернуть»; нет — закрыто. */
	let leaving = $state<'delete' | 'release'>();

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

	/** Отказ сохранения у своего поля; он же остаётся в полосе «Сохранить». */
	const at = (...fields: string[]) => errorAt(draft.saving.error, ...fields);

	function segment(id: string, on: boolean) {
		form.segments = (on ? [...chosen, id] : chosen.filter((s) => s !== id)).join(' ');
	}

	/** Без сервера на роутере правится только то, что роутера не касается (B14). */
	const missing = $derived(server.state === 'missing');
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
		<Input label={m.m_awgserver_dns_field()} hint={m.m_awgserver_dns_own_hint()} error={at('dns')} bind:value={form.dns} spellcheck={false} fullWidth />
	{/if}
{/snippet}

{#snippet endpoint()}
	<ServerField
		field="endpoint"
		hint={options?.endpointHost && !form.endpointHost ? m.m_awgserver_endpoint_auto({ host: options.endpointHost }) : undefined}
		error={at('endpointHost')}
		bind:value={form.endpointHost}
	/>
{/snippet}

{#snippet nat()}
	<Dropdown label={m.m_awgserver_nat_label()} bind:value={form.nat} options={nats} error={at('nat')} fullWidth />
{/snippet}

{#snippet lan()}
	{#each segments as s (s.id)}
		<Checkbox label={s.label} checked={chosen.includes(s.id)} onchange={(on) => segment(s.id, on)} />
	{:else}
		<span class="muted">{refused || (options ? m.m_awgserver_no_segments() : m.m_awgserver_conf_loading())}</span>
	{/each}
	{#if at('lanSegments')}<p class="error" role="alert">{at('lanSegments')}</p>{/if}
{/snippet}

{#snippet clients()}
	<FormToggle label={m.m_awgserver_clients_access()} hint={m.m_awgserver_clients_access_hint()} bind:checked={form.clientsAccess} />
{/snippet}

{#snippet policy()}
	<Dropdown label={m.m_awgserver_policy()} bind:value={form.policy} options={policies} hint={policyHint} error={at('policy')} fullWidth />
{/snippet}

{#snippet name()}
	<Input label={m.m_awgserver_name()} bind:value={form.name} error={at('name')} fullWidth />
{/snippet}

{#snippet net()}
	<ServerField
		field="net"
		hint={m.m_awgserver_net_hint()}
		error={at('address', 'prefix') ?? (draft.ready ? undefined : m.m_awgserver_net_invalid())}
		bind:value={form.net}
	/>
{/snippet}

{#snippet port()}
	<ServerField field="port" bind:value={form.port} error={at('port')} />
{/snippet}

{#snippet mtu()}
	<Input label="MTU" type="number" min="1280" max="1500" bind:value={form.mtu} error={at('mtu')} fullWidth />
{/snippet}

<section>
	<h2>{m.m_awgserver_routing()}</h2>
	<div class="routing"><RoutingRow {server} routerDns={options?.routerDns} /></div>
</section>
<!-- Пока идёт сохранение, правки не принимаются. -->
<div inert={draft.saving.busy} oninput={() => (draft.saving.error = null)}>
	<section>
		<h2>{m.m_awgserver_to_clients()}</h2>
		{@render line(m.m_awgserver_dns_clients(), dns)}
		{@render line(m.m_awgserver_endpoint(), endpoint)}
	</section>
	{#if missing}<Plate tone="warn" class="missing-note">{m.m_awgserver_missing_fields()}</Plate>{/if}
	<section class="router" inert={missing}>
		<h2>{m.m_awgserver_access()}</h2>
		{@render line(m.m_awgserver_nat(), nat)}
		{@render line(m.m_awgserver_segments(), lan)}
		{@render line('', clients)}
		{@render line(m.m_awgserver_policy_line(), policy)}
		{#if server.foreignAcl?.length}
			<p class="muted">{m.m_awgserver_foreign_acl({ names: server.foreignAcl.join(', ') })}</p>
		{/if}
	</section>
	<section class="router" inert={missing}>
		<h2>{m.m_awgserver_col_server()}</h2>
		{@render line(m.m_awgserver_name(), name)}
		{@render line(m.m_awgserver_net_line(), net)}
		{@render line(m.m_awgserver_port(), port)}
		{@render line('MTU', mtu)}
	</section>
</div>
{#if refused}<Plate tone="warn">{m.m_awgserver_options_failed({ reason: refused })}</Plate>{/if}
<div class="leave">
	<Button variant="danger" size="md" onclick={() => (leaving = 'delete')}>{m.m_awgserver_delete_server()}</Button>
	<!-- Нет на роутере — возвращать Keenetic нечего. -->
	{#if server.adopted && !missing}
		<Button size="md" onclick={() => (leaving = 'release')}>{m.m_awgserver_release()}</Button>
	{/if}
</div>

<LeaveServerModal open={!!leaving} release={leaving === 'release'} {server} {draft} onclose={() => (leaving = undefined)} />

<style>
	.leave {
		display: flex;
		flex-wrap: wrap;
		gap: 12px;
	}

	section {
		margin-bottom: 24px;
	}

	h2 {
		margin: 0 0 8px;
		font-size: 14px;
		font-weight: 500;
	}

	:global(.missing-note) {
		margin: 0 0 16px;
	}

	.router[inert] {
		opacity: 0.6;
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

	p.muted {
		margin: 0;
		font-size: 13px;
	}

	.error {
		margin: 0;
		font-size: 12px;
		color: var(--color-error);
	}

	@media (max-width: 600px) {
		.line {
			grid-template-columns: minmax(0, 1fr);
			row-gap: 4px;
		}
	}
</style>
