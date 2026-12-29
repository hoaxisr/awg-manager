<!-- «Как идти к серверам» и порты SOCKS5/HTTP. -->
<script lang="ts">
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, Dropdown } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { TargetContext } from './targets';
	import type { TunnelConfig } from './tunnelTypes';
	import { parseUplink, uplinkOptions, uplinkValue } from './uplinkChoice';

	interface Props {
		tunnel: TunnelConfig;
		tunnels: TunnelConfig[];
		ctx: TargetContext;
		readonly?: boolean;
		problem?: string;
		onedit: (change: Partial<TunnelConfig>) => void;
		onports: () => void;
	}

	let { tunnel, tunnels, ctx, readonly = false, problem, onedit, onports }: Props = $props();

	const ports = $derived((tunnel.inbounds ?? []).map((i) => i.port).join(', '));
</script>

<PageCard id="uplink" title={m.m_firc_uplink()} {problem}>
	<div class="fields">
		<Dropdown
			ariaLabel={m.m_firc_uplink()}
			value={uplinkValue(tunnel.uplink)}
			options={uplinkOptions(tunnel, tunnels, ctx)}
			disabled={readonly}
			fullWidth
			onchange={(v) => onedit({ uplink: parseUplink(v) })}
		/>
		<p class="kv-muted">{ports ? m.m_firc_ports_open({ ports }) : m.m_firc_ports_none()}</p>
		{#if !readonly}<div><Button variant="link" onclick={onports}>{m.m_firc_ports()}</Button></div>{/if}
	</div>
</PageCard>

<style>
	.fields {
		display: flex;
		flex-direction: column;
		gap: 14px;
	}

	p {
		margin: 0;
	}
</style>
