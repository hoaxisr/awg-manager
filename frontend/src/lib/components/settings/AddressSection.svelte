<!-- Адрес панели: сети и порт. Сохраняет общая полоса страницы. -->
<script lang="ts">
	import { foreignHost, upstreamAddress } from '$lib/utils/keendns';
	import { LoadError } from '$lib/components/layout';
	import { Checkbox, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { clockText, secondsUntil } from '$lib/utils/countdown.svelte';
	import { listenErrorText } from '$lib/utils/listenError';
	import type { AddressDraft } from './addressDraft.svelte';

	interface Props {
		address: AddressDraft;
	}

	let { address }: Props = $props();

	const view = $derived(address.server.data);
	const pending = secondsUntil(() => view?.until ?? 0);
	const moving = secondsUntil(() => address.move?.until ?? 0);
	const move = $derived(moving.left > 0 ? address.move : null);

	/** Чужие записи KeenDNS, ведущие на адрес панели: после смены порта они перестанут. */
	const stale = $derived.by(() => {
		const names = address.publications.data;
		if (!view || !names || !address.portChanged) return [];
		return names.foreign
			.filter((r) => view.addresses.includes(upstreamAddress(r.upstream)))
			.map((r) => foreignHost(names, r.name));
	});
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.address_title()}</h2>
	<p class="kv-desc">{m.address_desc()}</p>

	{#if view}
		{#if view.fixed}<p class="kv-desc">{m.address_fixed()}</p>{/if}
		{#if move}
			<p class="kv-desc">{m.address_moving({ time: clockText(moving.left) })}</p>
			<div class="kv-links">
				{#each move.links as link (link)}
					<a class="kv-link" href={link}>{new URL(link).origin}</a>
				{/each}
			</div>
		{:else if view.pending}
			<p class="kv-desc">{m.address_pending({ time: clockText(pending.left) })}</p>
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
				{#if host.toLowerCase() === location.hostname}{m.address_stale_here()}{/if}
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
