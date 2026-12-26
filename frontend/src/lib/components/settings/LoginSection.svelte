<script lang="ts">
	import { Dropdown } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { coreAuth } from '$lib/stores/coreAuth';
	import { type SettingsDraft, ttlOptions } from './settingsDraft.svelte';

	interface Props {
		settings: SettingsDraft;
	}

	let { settings }: Props = $props();
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.settings_login_title()}</h2>
	<p class="kv-desc">{$coreAuth.method === 'entware' ? m.settings_login_entware() : m.settings_login_router()}</p>
	<div class="kv-fields kv-fields-narrow">
		<Dropdown
			label={m.settings_ttl_label()}
			value={String(settings.draft.sessionTtlHours)}
			options={ttlOptions(settings.saved.sessionTtlHours)}
			disabled={settings.writing.busy}
			onchange={(v) => settings.set('sessionTtlHours', Number(v))}
			fullWidth
		/>
	</div>
</section>
