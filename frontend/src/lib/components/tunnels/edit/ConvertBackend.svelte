<!-- Перевод туннеля с модуля ядра на средства Keenetic: подтверждение с перечнем и сам перевод. Открыто, пока смонтировано. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { Button, Modal } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { LoadingSpinner } from '$lib/components/layout';
	import { convert, convertPlan, type ConvertBound, type ConvertPlan, type Tunnel } from '$lib/api/tunnels';
	import { tunnels } from '$lib/stores/tunnels';
	import { failureText } from '$lib/utils/failure';
	import { locale, m } from '$lib/i18n';

	let { tunnel, onclose }: { tunnel: Tunnel; onclose: () => void } = $props();

	let plan = $state<ConvertPlan | null>(null);
	let busy = $state(false);
	let error = $state('');

	onMount(async () => {
		try {
			plan = await convertPlan(tunnel.id);
		} catch (e) {
			error = failureText(m.tunnel_convert_plan_failed(), e);
		}
	});

	const names = (list: string[]) => new Intl.ListFormat(locale.current).format(list.map((n) => `«${n}»`));

	function bound({ kind, value }: ConvertBound): string {
		if (kind === 'dnsRoute') return m.tunnel_convert_dns_route({ value });
		if (kind === 'nameServer') return m.tunnel_convert_name_server({ value });
		return value === 'default' ? m.tunnel_convert_route_default() : m.tunnel_convert_route({ value });
	}

	// Пока перевод идёт, окно не закрыть: ядро его не прервёт, а итог человек должен увидеть.
	function close(): void {
		if (!busy) onclose();
	}

	async function run(): Promise<void> {
		busy = true;
		error = '';
		try {
			await convert(tunnel.id);
			await tunnels.refetch();
			onclose();
		} catch (e) {
			error = failureText(m.tunnel_convert_failed(), e);
		} finally {
			busy = false;
		}
	}
</script>

<Modal open title={m.tunnel_convert_title()} onclose={close} closeOnBackdrop={!busy}>
	{#if plan && !plan.possible}
		<p>{plan.refusal}</p>
	{:else if plan}
		<div class="convert">
			<p>{m.tunnel_convert_lead({ name: tunnel.name })}</p>
			<h4>{m.tunnel_convert_changes()}</h4>
			<ul>
				<li>
					{m.tunnel_convert_outage()}
					{#if plan.children.length}{m.tunnel_convert_outage_children({ names: names(plan.children.map((c) => c.name)) })}{/if}
				</li>
				{#if plan.interface}<li>{m.tunnel_convert_interface({ interface: plan.interface.ndms })}</li>{/if}
				{#if plan.policies.length}
					<li>{(plan.policies.length === 1 ? m.tunnel_convert_policy : m.tunnel_convert_policies)({ names: names(plan.policies) })}</li>
				{/if}
				{#if plan.hiddenFromExits}<li>{m.tunnel_convert_exits()}</li>{/if}
				{#if plan.keepalive}<li>{m.tunnel_convert_keepalive(plan.keepalive)}</li>{/if}
			</ul>
			{#if plan.moved.length}
				<h4>{m.tunnel_convert_moved()}</h4>
				<ul>
					{#each plan.moved as item}<li>{bound(item)}</li>{/each}
				</ul>
			{/if}
			<p class="kv-desc">{m.tunnel_convert_left()}</p>
			<p class="kv-desc">{m.tunnel_convert_one_way()}</p>
		</div>
	{:else if !error}
		<LoadingSpinner />
	{/if}
	{#if error}<Plate tone="error" role="alert">{error}</Plate>{/if}

	{#snippet actions()}
		<Button variant="secondary" size="md" onclick={close} disabled={busy}>
			{plan?.possible ? m.common_cancel() : m.common_close()}
		</Button>
		{#if plan?.possible}
			<Button variant="primary" size="md" onclick={() => void run()} loading={busy}>{m.tunnel_convert_submit()}</Button>
		{/if}
	{/snippet}
</Modal>

<style>
	.convert {
		font-size: 14px;
		line-height: 1.45;
		overflow-wrap: anywhere;
	}

	.convert p {
		margin: 0 0 12px;
	}

	.convert h4 {
		margin: 14px 0 6px;
		font-size: 14px;
		font-weight: 700;
	}

	.convert ul {
		margin: 0;
		padding-left: 18px;
		list-style: disc;
	}

	.convert li {
		margin: 0 0 6px;
	}

	.convert .kv-desc {
		margin: 14px 0 0;
	}
</style>
