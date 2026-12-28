<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { LoadError, LoadingSpinner, PageContainer, PageHeader, SaveError } from '$lib/components/layout';
	import {
		AddressDraft,
		AddressSection,
		ApiKeySection,
		LanguageSection,
		LoginSection,
		RestartSection,
		SettingsDraft,
	} from '$lib/components/settings';
	import { LeaveGuard, SaveBar } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { listenFailure } from '$lib/utils/listenError';
	import { legacySettingsHref } from '$lib/utils/settingsLink';

	const settings = new SettingsDraft();
	const address = new AddressDraft();

	const dirty = $derived(settings.dirty || address.dirty);
	const note = $derived.by(() => {
		const next = address.next;
		if (!next || settings.writing.error || address.writing.error) return '';
		return next.stays ? m.address_note({ url: next.url }) : m.address_note_open({ url: next.url });
	});

	/** Одна кнопка на оба черновика; настройки не записались — адрес не трогаем. */
	async function save(): Promise<void> {
		address.writing.error = null;
		if (settings.dirty && !(await settings.save())) return;
		if (address.dirty) await address.save();
	}

	function reset(): void {
		settings.reset();
		address.reset();
	}

	onMount(() => {
		const moved = legacySettingsHref(page.url);
		if (moved) return void goto(moved, { replaceState: true });
		const off = [settings.start(), address.start()];
		return () => {
			for (const stop of off) stop();
		};
	});
</script>

<PageContainer width="full">
	<PageHeader description={m.settings_page_desc()} />

	{#if settings.auth}
		<LanguageSection {settings} />
		<LoginSection {settings} />
		<AddressSection {address} />
		<ApiKeySection issued={settings.auth.apiKey} onchanged={() => void settings.server.reload()} />
		<RestartSection />

		<SaveBar
			{dirty}
			saving={settings.writing.busy || address.writing.busy}
			disabled={address.dirty && !address.portValid}
			{note}
			onsave={() => void save()}
			oncancel={reset}
		>
			<SaveError error={settings.writing.error} />
			<SaveError error={listenFailure(address.writing.error)} />
		</SaveBar>
	{:else if settings.server.error}
		<LoadError title={m.settings_load_failed()} error={settings.server.error} onretry={() => settings.server.reload()} />
	{:else}
		<LoadingSpinner />
	{/if}
</PageContainer>

<LeaveGuard {dirty} text={m.settings_unsaved()} ondiscard={reset} />
