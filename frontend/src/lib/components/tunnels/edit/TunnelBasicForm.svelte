<!-- Вкладка «Основное» карточки туннеля. -->
<script lang="ts">
	import { Button, Input } from '$lib/components/ui';
	import type { Tunnel } from '$lib/api/tunnels';
	import { keepaliveHint } from '$lib/utils/keepalive';
	import { numberOf, type TunnelForm, type TunnelFormErrors } from './model';
	import { m } from '$lib/i18n';

	interface Props {
		tunnel: Tunnel;
		form: TunnelForm;
		errors: TunnelFormErrors;
		onsubmit: () => void;
	}

	let { tunnel, form = $bindable(), errors, onsubmit }: Props = $props();

	const keepaliveApplied = $derived(keepaliveHint(tunnel.backend, form.persistentKeepalive));
	const err = (field: string) => errors[field]?.join(', ');
	const pskState = $derived(
		form.pskRemove ? m.tunnel_card_psk_removing() : tunnel.hasPresharedKey ? m.tunnel_card_key_set() : m.tunnel_card_psk_unset(),
	);

	function togglePskRemove(): void {
		form.pskRemove = !form.pskRemove;
		if (form.pskRemove) form.presharedKey = '';
	}
</script>

<form class="tab-form" onsubmit={(e) => { e.preventDefault(); onsubmit(); }}>
	<section class="kv-section">
		<h2 class="kv-title">{m.tunnel_detail_section_name()}</h2>
		<div class="kv-fields">
			<Input id="name" label={m.tunnel_edit_name_label()} error={err('name')} fullWidth bind:value={form.name} />
		</div>
	</section>

	<section class="kv-section">
		<h2 class="kv-title">{m.tunnel_detail_section_interface()}</h2>
		<div class="kv-fields">
			<Input id="private-key" type="password" autocomplete="new-password" label={m.tunnel_card_private_key()} placeholder={m.tunnel_card_key_set()} help={m.tunnel_card_private_key_help()} error={err('privateKey')} fullWidth bind:value={form.privateKey} />
			{#if tunnel.publicKey}
				<div class="kv-row">
					<span class="kv-label">{m.tunnel_card_our_key()}</span>
					<span class="kv-value kv-mono">{tunnel.publicKey}</span>
				</div>
			{/if}
			<div class="kv-fields-row">
				<Input id="address-v4" label={m.tunnel_detail_ipv4_address()} placeholder="10.0.0.2/32" error={err('ipv4')} fullWidth bind:value={form.ipv4} />
				<Input id="mtu" type="number" label="MTU" help={m.tunnel_card_mtu_help()} error={err('mtu')} fullWidth value={String(form.mtu ?? '')} oninput={(v) => (form.mtu = numberOf(v))} />
			</div>
			<Input id="address-v6" label={m.tunnel_detail_ipv6_address()} placeholder={m.tunnel_detail_ipv6_placeholder()} error={err('ipv6')} fullWidth bind:value={form.ipv6} />
			<Input id="dns" label="DNS" help={m.tunnel_card_dns_help()} placeholder="1.1.1.1, 8.8.8.8" error={err('dns')} fullWidth bind:value={form.dns} />
		</div>
	</section>

	<section class="kv-section">
		<h2 class="kv-title">{m.tunnel_detail_section_peer()}</h2>
		<div class="kv-fields">
			<div class="kv-row">
				<span class="kv-label">{m.tunnel_detail_public_key()}</span>
				<span class="kv-value kv-mono">{tunnel.peer.publicKey}</span>
			</div>
			<Input id="endpoint" label={m.tunnel_card_endpoint()} placeholder={m.tunnel_detail_endpoint_placeholder()} error={err('endpoint')} fullWidth bind:value={form.endpoint} />
			<div class="kv-fields-row">
				<Input id="allowedIPs" label={m.tunnel_card_allowed_ips()} help={m.tunnel_card_allowed_ips_help()} error={err('allowedIPs')} fullWidth bind:value={form.allowedIPs} />
				<Input id="persistentKeepalive" label={m.tunnel_card_keepalive()} help={m.tunnel_card_keepalive_help()} error={err('persistentKeepalive')} fullWidth bind:value={form.persistentKeepalive} />
			</div>
			{#if keepaliveApplied !== null}
				<p class="kv-desc">{m.tunnel_detail_keepalive_applied({ seconds: keepaliveApplied })}</p>
			{:else if form.persistentKeepalive.trim() === ''}
				<p class="kv-desc">{m.tunnel_card_keepalive_off()}</p>
			{/if}
			<div>
				<Input id="psk" type="password" autocomplete="new-password" label={m.tunnel_card_psk()} placeholder={pskState} help={m.tunnel_card_psk_help()} error={err('presharedKey')} disabled={form.pskRemove} fullWidth bind:value={form.presharedKey} />
				{#if form.pskRemove || tunnel.hasPresharedKey}
					<div class="kv-links">
						<Button variant="link" onclick={togglePskRemove}>{form.pskRemove ? m.tunnel_card_psk_restore() : m.tunnel_card_psk_remove()}</Button>
					</div>
				{/if}
			</div>
		</div>
	</section>
</form>
