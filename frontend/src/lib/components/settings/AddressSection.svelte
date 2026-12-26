<!-- Адрес панели: сети и порт. Сохраняет общая полоса страницы. -->
<script lang="ts">
	import { LoadError } from '$lib/components/layout';
	import { Button, Checkbox, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { clockText, secondsUntil } from '$lib/utils/countdown.svelte';
	import { listenErrorText } from '$lib/utils/listenError';
	import type { AddressDraft } from './addressDraft.svelte';

	interface Props {
		address: AddressDraft;
	}

	let { address }: Props = $props();

	const view = $derived(address.server.data);
	const clock = secondsUntil(() => address.waiting?.until ?? 0);
	const waiting = $derived(clock.left > 0 ? address.waiting : null);
	const origin = (link: string) => new URL(link).origin;

	$effect(() => {
		if (address.waiting && clock.left === 0) void address.expired();
	});

	/** Записи KeenDNS, которые после смены порта перестанут открывать панель. */
	const stale = $derived(address.portChanged ? address.panelNames : []);
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.address_title()}</h2>
	<p class="kv-desc">{m.address_desc()}</p>

	{#if view}
		{#if view.fixed}<p class="kv-desc">{m.address_fixed()}</p>{/if}
		{#if waiting?.links.length}
			{@const [first, ...others] = waiting.links}
			<p class="kv-desc">{m.address_moving({ time: clockText(clock.left) })}</p>
			<Button variant="primary" size="md" href={first}>
				{others.length ? m.address_open_url({ url: origin(first) }) : m.address_open()}
			</Button>
			{#if others.length}
				<div class="kv-links">
					{#each others as link (link)}
						<a class="kv-link" href={link}>{origin(link)}</a>
					{/each}
				</div>
			{/if}
		{:else if waiting}
			<p class="kv-desc">{m.address_pending({ time: clockText(clock.left) })}</p>
		{:else if address.returned}
			<p class="kv-plate kv-warn" role="status">{m.address_returned()}</p>
		{/if}

		{#each address.rows as row (row.id)}
			<Checkbox
				checked={row.checked}
				label={row.label}
				disabled={address.locked || address.writing.busy || (!row.checked && !row.address)}
				onchange={(on) => address.toggle(row.id, on)}
			>
				{#snippet note()}
					{#if row.address}
						http://{row.address}:{address.port}
					{:else}
						{row.missing ? m.address_missing() : m.address_no_address()}
					{/if}
				{/snippet}
			</Checkbox>
		{/each}

		<div class="kv-fields kv-fields-narrow port">
			<Input
				type="number"
				label={m.address_port()}
				min="1"
				max="65535"
				value={address.port}
				error={address.locked || address.portValid ? undefined : m.address_err_port()}
				disabled={address.locked || address.writing.busy}
				oninput={(v) => address.setPort(v)}
				fullWidth
			/>
		</div>

		{#each stale as host (host)}
			<p class="kv-plate kv-warn stale">
				<b>{m.address_stale_title({ host })}</b>
				{m.address_stale_text({ port: view.port })}
				<!-- Открыли по этому же имени: после смены порта оно не откроется и для подтверждения. -->
				{#if host === location.hostname}{m.address_stale_here()}{/if}
			</p>
		{/each}

		{#if address.writing.error}
			<p class="field-callout-warn" role="alert">{listenErrorText(address.writing.error)}</p>
		{/if}
	{:else if address.server.error}
		<LoadError title={m.address_load_failed()} error={address.server.error} onretry={() => address.server.reload()} />
	{/if}
</section>

<style>
	.port {
		margin-top: 12px;
	}

	.stale {
		max-width: 720px;
		margin: 12px 0 0;
	}
</style>
