<!-- Вкладка «Общие»: язык и действия с панелью. Вид — один (стиль Keenetic), выбор режима — в панели по шестерёнке. -->
<script lang="ts">
	import { experimentalSettingsUnlocked } from '$lib/stores/experimentalSettingsUnlocked';
	import ExperimentalSettingsCard from './ExperimentalSettingsCard.svelte';
	import LanguageCard from './LanguageCard.svelte';
	import ServiceActionsCard from './ServiceActionsCard.svelte';
</script>

<div class="settings-columns">
	<div class="settings-column">
		<LanguageCard />
		<ServiceActionsCard />
		{#if $experimentalSettingsUnlocked}
			<ExperimentalSettingsCard />
		{/if}
	</div>
</div>
