<!-- Вкладка «Проверка» карточки туннеля: настройки проверки связи. -->
<script lang="ts">
	import { HeartPulse } from 'lucide-svelte';
	import { SettingsSectionLabel } from '$lib/components/settings';
	import { Dropdown, Toggle } from '$lib/components/ui';
	import type { CheckMethod } from '$lib/api/tunnels';
	import type { TunnelForm, TunnelFormErrors } from './model';
	import { m } from '$lib/i18n';

	interface Props {
		form: TunnelForm;
		errors: TunnelFormErrors;
		/** Адрес, по которому проверка идёт на деле. */
		target: string;
	}

	let { form = $bindable(), errors, target }: Props = $props();

	const methods = $derived([
		{ value: 'http' as CheckMethod, label: m.tunnel_card_check_http() },
		{ value: 'warp' as CheckMethod, label: m.tunnel_card_check_warp() },
	]);
</script>

{#snippet error(field: string)}
	{#if errors[field]}<p class="field-hint is-error">{errors[field]}</p>{/if}
{/snippet}

<div class="tab-form">
	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_card_check_section()} icon={HeartPulse} tone="green" header />
		<Toggle checked={form.checkEnabled} onchange={(on) => (form.checkEnabled = on)} label={m.tunnel_card_check_enabled()} spinner="none" />
		<div class="flex flex-col gap-1.5 field">
			<Dropdown
				label={m.tunnel_card_check_method()}
				value={form.checkMethod}
				options={methods}
				onchange={(v) => {
					form.checkMethod = v;
					// Адрес у WARP постоянный: заданный ядро отвергает.
					if (v === 'warp') form.checkTarget = '';
				}}
				fullWidth
			/>
		</div>
		{#if form.checkMethod === 'http'}
			<div class="flex flex-col gap-1.5 field">
				<label class="field-label" for="check-target">{m.tunnel_card_check_target()}</label>
				<input type="text" id="check-target" class="field-input" class:is-error={!!errors.checkTarget} bind:value={form.checkTarget} />
				{@render error('checkTarget')}
				<p class="field-hint">{m.tunnel_card_check_target_hint({ target })}</p>
			</div>
		{:else}
			<div class="flex flex-col gap-1.5 field">
				<label class="field-label" for="check-colos">{m.tunnel_card_check_colos()}</label>
				<input type="text" id="check-colos" class="field-input" class:is-error={!!errors.excludeColos} bind:value={form.excludeColos} />
				{@render error('excludeColos')}
				<p class="field-hint">{m.tunnel_card_check_colos_hint()}</p>
			</div>
		{/if}
		<div class="flex flex-col gap-1.5 field">
			<label class="field-label" for="check-interval">{m.tunnel_card_check_interval()}</label>
			<input type="number" id="check-interval" class="field-input" class:is-error={!!errors.checkInterval} bind:value={form.checkInterval} />
			{@render error('checkInterval')}
		</div>
		<div class="flex flex-col gap-1.5 field">
			<label class="field-label" for="check-threshold">{m.tunnel_card_check_threshold()}</label>
			<input type="number" id="check-threshold" class="field-input" class:is-error={!!errors.checkThreshold} bind:value={form.checkThreshold} />
			{@render error('checkThreshold')}
		</div>
	</section>
</div>

<style>
	.tunnel-section {
		background: var(--color-settings-surface-bg);
	}

	.field {
		margin-top: 12px;
	}
</style>
