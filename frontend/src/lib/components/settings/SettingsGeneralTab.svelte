<!-- Вкладка «Общие»: язык, внешний вид, действия с панелью. -->
<script lang="ts">
	import { experimentalSettingsUnlocked } from '$lib/stores/experimentalSettingsUnlocked';
	import ExperimentalSettingsCard from './ExperimentalSettingsCard.svelte';
	import LanguageCard from './LanguageCard.svelte';
	import ServiceActionsCard from './ServiceActionsCard.svelte';
	import ThemeSchemeCard from './ThemeSchemeCard.svelte';
</script>

<div class="settings-columns">
	<div class="settings-column">
		<LanguageCard />
		<ServiceActionsCard />
		{#if $experimentalSettingsUnlocked}
			<ExperimentalSettingsCard />
		{/if}
	</div>
	<div class="settings-column">
		<ThemeSchemeCard />
	</div>
</div>
