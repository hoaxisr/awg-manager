<!-- Вкладка «Маскировка» туннеля PhobosWG: параметры движка. Редкое — под «Показать дополнительные настройки». -->
<script lang="ts">
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import MoreSettings from '$lib/components/routing/MoreSettings.svelte';
	import { Dropdown, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { PhobosCard } from './card.svelte';
	import ComponentNotice from './ComponentNotice.svelte';
	import { RANGES, type FieldName, type Form } from './form';
	import { phobosState, type Component } from './state.svelte';

	/** `noticed` — плашка о компоненте с кнопкой уже стоит под состоянием туннеля. */
	let { card, component, noticed }: { card: PhobosCard; component: Component; noticed: boolean } = $props();

	const err = (field: FieldName) => (card.refused?.field === field ? card.refused.text : undefined);
	const version = $derived(component === 'running' ? ($phobosState.data?.engine.version ?? '') : '');
	const masking = $derived([
		{ value: 'AUTO', label: m.m_phobos_masking_auto() },
		{ value: 'STUN', label: m.m_phobos_masking_stun() },
		{ value: 'MEDIA', label: m.m_phobos_masking_media() },
		{ value: 'NONE', label: m.m_phobos_masking_none() },
	]);
	/** Что-то под «дополнительными» отвергнуто: раздел открывается сам. */
	const force = $derived(!!card.refused?.field && Object.hasOwn(RANGES, card.refused.field));

	type Numeric = Exclude<keyof Form, 'key' | 'masking'>;
</script>

{#snippet number(name: Numeric, label: string, hint: string, help?: string)}
	{#if card.form}
		<Input {label} {hint} {help} inputmode={name === 'mediaSsrc' ? undefined : 'numeric'} error={err(name)} fullWidth bind:value={card.form[name]} />
	{/if}
{/snippet}

<section class="kv-section">
	<h2 class="kv-title">PhobosWG</h2>
	{#if (component === 'absent' || component === 'down') && noticed}
		<p class="kv-desc">{m.m_phobos_component_for_card()}</p>
	{:else if component === 'absent' || component === 'down'}
		<ComponentNotice absent={component === 'absent'} text={m.m_phobos_component_for_card()} />
	{:else if card.row && card.form}
		<p class="kv-desc">{m.m_phobos_engine_credit({ version })}</p>
		<div class="kv-fields">
			<Input
				label={m.m_phobos_key()}
				type="password"
				autocomplete="new-password"
				placeholder={card.row.hasKey ? m.tunnel_card_key_set() : m.tunnel_card_psk_unset()}
				help={m.m_phobos_key_help()}
				hint={card.row.hasKey ? m.m_phobos_key_keep() : undefined}
				error={err('key') ?? (card.row.hasKey ? undefined : m.m_phobos_key_missing())}
				fullWidth
				bind:value={card.form.key}
			/>
			<Dropdown
				label={m.tunnel_detail_tab_obfuscation()}
				value={card.form.masking}
				options={masking}
				hint={m.m_phobos_masking_hint()}
				onchange={(v) => card.form && (card.form.masking = v as Form['masking'])}
				fullWidth
			/>
			<MoreSettings {force}>
				{@render number('relayPort', m.m_phobos_relay_port(), m.m_phobos_relay_port_hint())}
				<p class="kv-desc">{m.m_phobos_more_desc()}</p>
				{@render number('idleTimeout', m.m_phobos_idle(), m.m_phobos_idle_hint(), m.m_phobos_server_key({ key: 'idle-timeout' }))}
				{@render number('inTimeout', m.m_phobos_in(), m.m_phobos_in_hint(), m.m_phobos_in_help())}
				{@render number('maxDummy', m.m_phobos_dummy(), m.m_phobos_dummy_hint(), m.m_phobos_server_key({ key: 'max-dummy' }))}
				{@render number(
					'obfuscateBytes',
					m.m_phobos_bytes(),
					card.form.masking === 'MEDIA' ? m.m_phobos_bytes_hint_media() : m.m_phobos_bytes_hint(),
					m.m_phobos_server_key({ key: 'obfuscate-bytes' }),
				)}
				{#if card.form.masking === 'MEDIA'}
					{@render number('mediaPt', m.m_phobos_media_pt(), m.m_phobos_media_pt_hint(), m.m_phobos_server_key_same({ key: 'media-pt' }))}
					{@render number('mediaSsrc', m.m_phobos_media_ssrc(), m.m_phobos_media_ssrc_hint(), m.m_phobos_server_key_same({ key: 'media-ssrc' }))}
					{@render number('mediaClock', m.m_phobos_media_clock(), m.m_phobos_media_clock_hint(), m.m_phobos_server_key({ key: 'media-clock' }))}
				{/if}
			</MoreSettings>
		</div>
		<p class="kv-desc">{m.m_phobos_save_note()}</p>
	{:else if $phobosState.error}
		<LoadError title={m.m_phobos_load_failed()} error={$phobosState.error} onretry={() => phobosState.refetch()} />
	{:else}
		<LoadingSpinner size="sm" />
	{/if}
</section>
