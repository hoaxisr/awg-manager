<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { LoadError, LoadingSpinner, PageContainer, PageHeader, SaveError } from '$lib/components/layout';
	import { ApiKeySection, LanguageSection, LoginSection, SettingsDraft } from '$lib/components/settings';
	import { LeaveGuard, SaveBar } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { legacySettingsHref } from '$lib/utils/settingsLink';

	const settings = new SettingsDraft();

	onMount(() => {
		const moved = legacySettingsHref(page.url);
		if (moved) return void goto(moved, { replaceState: true });
		return settings.start();
	});
</script>

<PageContainer width="full">
	<PageHeader description={m.settings_page_desc()} />

	{#if settings.auth}
		<LanguageSection {settings} />
		<LoginSection {settings} />
		<ApiKeySection issued={settings.auth.apiKey} onchanged={() => void settings.server.reload()} />

		<SaveBar dirty={settings.dirty} saving={settings.writing.busy} onsave={() => void settings.save()} oncancel={settings.reset}>
			<SaveError error={settings.writing.error} />
		</SaveBar>
	{:else if settings.server.error}
		<LoadError title={m.settings_load_failed()} error={settings.server.error} onretry={() => settings.server.reload()} />
	{:else}
		<LoadingSpinner />
	{/if}
</PageContainer>

<LeaveGuard dirty={settings.dirty} text={m.settings_unsaved()} ondiscard={settings.reset} />
