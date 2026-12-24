<!-- Панель по шестерёнке (как выезжающая справа панель роутера): язык, тема,
     справка, поддержка проекта; внизу версия и выход. -->
<script lang="ts">
	import { afterNavigate, goto } from '$app/navigation';
	import { SideDrawer, SegmentedControl, Button } from '$lib/components/ui';
	import type { SegmentedOption } from '$lib/components/ui/segmentedControl';
	import { m, locale, LOCALES, LOCALE_LABELS, type Locale } from '$lib/i18n';
	import { theme, type ThemeModePreference } from '$lib/stores/theme';
	import { handleVersionBadgeClick } from '$lib/utils/versionBadgeEasterEgg';
	import { logoutRequest } from '$lib/stores/logoutRequest';

	interface Props {
		open: boolean;
		onClose: () => void;
		authDisabled: boolean;
		currentVersion: string;
		isPreRelease: boolean;
		onOpenDonate: () => void;
	}

	let { open, onClose, authDisabled, currentVersion, isPreRelease, onOpenDonate }: Props = $props();

	const localeOptions: SegmentedOption<Locale>[] = LOCALES.map((value) => ({ value, label: LOCALE_LABELS[value] }));
	const themeOptions = $derived<{ value: ThemeModePreference; label: string }[]>([
		{ value: 'system', label: m.drawer_theme_system() },
		{ value: 'light', label: m.drawer_theme_light() },
		{ value: 'dark', label: m.drawer_theme_dark() },
	]);

	// Любой завершённый переход снимает просьбу: и сам выход (`/logout` её уже прочла),
	// и обычный — после «Остаться» в вопросе страницы.
	afterNavigate(() => {
		logoutRequest.pending = false;
	});

	/** Выход — переход: страница, которую нельзя бросить молча, спросит, как при любом уходе. */
	function logout() {
		onClose();
		logoutRequest.pending = true;
		void goto('/logout');
	}
</script>

<SideDrawer {open} {onClose} title={m.header_panel()} width={384}>
	<div class="drawer-body">
		<div class="field">
			<span class="field-label">{m.drawer_language()}</span>
			<SegmentedControl
				value={locale.current}
				options={localeOptions}
				ariaLabel={m.drawer_language()}
				onchange={(next) => locale.set(next)}
			/>
		</div>

		<label class="field">
			<span class="field-label">{m.drawer_theme()}</span>
			<select
				value={$theme.preference}
				onchange={(e) => theme.setMode(e.currentTarget.value as ThemeModePreference)}
			>
				{#each themeOptions as option (option.value)}
					<option value={option.value}>{option.label}</option>
				{/each}
			</select>
		</label>

		<nav class="links">
			<a class="kv-link" href="/terms" onclick={onClose}>{m.drawer_terms()}</a>
			<button type="button" class="kv-link" onclick={onOpenDonate}>{m.header_donate()}</button>
		</nav>

		<div class="spacer"></div>

		{#if currentVersion}
			<button
				type="button"
				class="version"
				class:prerelease={isPreRelease}
				aria-label={m.header_version()}
				onclick={() => handleVersionBadgeClick({ hasUpdate: false, onSettingsPage: true })}
			>v{currentVersion}</button>
		{/if}

		{#if !authDisabled}
			<Button variant="primary" fullWidth onclick={logout}>{m.header_logout()}</Button>
		{/if}
	</div>
</SideDrawer>

<style>
	.drawer-body {
		display: flex;
		flex-direction: column;
		gap: 16px;
		min-height: 100%;
	}

	.field {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.field-label {
		font-size: 12px;
		color: var(--color-text-muted);
	}

	.links {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 12px;
	}

	.spacer {
		flex: 1;
	}

	.version {
		align-self: flex-start;
		padding: 0;
		border: none;
		background: none;
		color: var(--color-text-muted);
		font: inherit;
		font-size: 12px;
		cursor: default;
	}

	.version.prerelease {
		color: var(--color-warning);
	}
</style>
