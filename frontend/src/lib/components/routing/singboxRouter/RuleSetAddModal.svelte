<script lang="ts">
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import SingboxSettingsModal from './SingboxSettingsModal.svelte';
	import {
		Button,
		Dropdown,
		SegmentedControl,
		SyntaxHighlightedTextarea,
		type DropdownOption,
		type SegmentedOption,
	} from '$lib/components/ui';
	import { highlightJson } from '$lib/utils/shareEditorHighlight';
	import { api } from '$lib/api/client';
	import type { GeoFileEntry, SingboxRouterRuleSet } from '$lib/types';
	import type { OutboundGroup } from './outboundOptions';
	import {
		analyzeInlineRuleListLossy,
		isInlineRuleListEmpty,
		parseInlineRuleList,
		stringifyInlineRuleList,
		validateRuleSetTag,
	} from '$lib/utils/singboxInlineRules';
	import { expandGeoLinesInInput } from '$lib/utils/singboxInlineGeoExpand';
	import { datInfo } from '$lib/utils/ruleSetType';
	import { buildDownloadDetourOptions } from './outboundOptions';
	import InlineRuleListEditor from './InlineRuleListEditor.svelte';
	import GeoTagPicker from './GeoTagPicker.svelte';

	interface Props {
		ruleSet?: SingboxRouterRuleSet;
		outboundOptions: OutboundGroup[];
		onClose: () => void;
		onSave: (rs: SingboxRouterRuleSet) => Promise<void> | void;
	}
	let { ruleSet, outboundOptions, onClose, onSave }: Props = $props();

	type RuleSetFormType = 'remote' | 'local' | 'inline' | 'geosite' | 'geoip';

	// ── constants ───────────────────────────────────────────────
	const UPDATE_INTERVAL_OPTIONS = $derived<DropdownOption[]>([
		{ value: '6h', label: '6h' },
		{ value: '12h', label: '12h' },
		{ value: '24h', label: m.routing_singbox_ruleset_interval_24h() },
		{ value: '168h', label: m.routing_singbox_ruleset_interval_168h() },
	]);

	const typeOptions: SegmentedOption<RuleSetFormType>[] = [
		{ value: 'remote', label: 'Remote' },
		{ value: 'local', label: 'Local' },
		{ value: 'inline', label: 'Inline' },
		{ value: 'geosite', label: 'Geosite' },
		{ value: 'geoip', label: 'GeoIP' },
	];

	const formatOptions: SegmentedOption<'binary' | 'source'>[] = [
		{ value: 'binary', label: 'Binary (.srs)' },
		{ value: 'source', label: 'Source (JSON)' },
	];

	const inlineModeOptions = $derived<SegmentedOption<'list' | 'json'>[]>([
		{ value: 'list', label: m.routing_singbox_ruleset_mode_list() },
		{ value: 'json', label: 'JSON' },
	]);

	// ── derived ────────────────────────────────────────────────
	const downloadDetourOptions = $derived<DropdownOption[]>(
		buildDownloadDetourOptions(outboundOptions, m.routing_singbox_ruleset_download_auto()),
	);

	const isEditing = $derived(Boolean(ruleSet));

	// ── line numbers for JSON editor ─────────────────────
	function lineNumbersFor(text: string): string {
		const count = Math.max(1, text.split(/\r?\n/).length);
		return Array.from({ length: count }, (_, i) => String(i + 1)).join('\n');
	}

	let rulesJsonTextarea = $state<HTMLTextAreaElement | null>(null);
	let rulesJsonLineNumberGutter = $state<HTMLPreElement | null>(null);

	function syncRulesJsonLineNumbersScroll(): void {
		if (!rulesJsonTextarea || !rulesJsonLineNumberGutter) return;
		rulesJsonLineNumberGutter.scrollTop = rulesJsonTextarea.scrollTop;
	}

	// ── form state ──────────────────────────────────────────────
	// For inline rule sets: 'list' = smart-line-by-line, 'json' = raw JSON array
	let inlineMode: 'list' | 'json' = $state('list');

	let rulesList = $state('');

	let type = $state<RuleSetFormType>('remote');
	let format: 'binary' | 'source' = $state('binary');

	// На правке тип и формат — природа набора (UpdateRuleSet с тем же tag):
	// менять нельзя, показываем read-only. Создание нового — сегмент-выбор.
	const typeLabel = $derived(typeOptions.find((o) => o.value === type)?.label ?? type);
	const formatLabel = $derived(formatOptions.find((o) => o.value === format)?.label ?? format);

	let tag = $state('');
	let url = $state('');
	let updateInterval = $state('24h');
	let downloadDetour = $state('');
	let path = $state('');
	let rulesJson = $state('');
	let geoFiles = $state<GeoFileEntry[]>([]);
	let selectedGeoTags = $state<string[]>([]);
	let geoFilesLoading = $state(false);

	const rulesJsonLineNumbers = $derived(lineNumbersFor(rulesJson));

	let busy = $state(false);
	let error = $state('');
	let errorKind = $state<'' | 'json-invalid' | 'json-array' | 'geo-tag' | 'url' | 'path' | 'lossy' | 'inline-empty' | 'list-empty' | 'no-lines'>('');
	let errorArg = $state('');
	const errorText = $derived.by(() => {
		if (error) return error;
		switch (errorKind) {
			case 'json-invalid':
				return m.routing_singbox_ruleset_err_json_invalid({ message: errorArg });
			case 'json-array':
				return m.routing_singbox_ruleset_err_json_array();
			case 'geo-tag':
				return m.routing_singbox_ruleset_err_geo_tag();
			case 'url':
				return m.routing_singbox_ruleset_err_url();
			case 'path':
				return m.routing_singbox_ruleset_err_path();
			case 'lossy':
				return m.routing_singbox_ruleset_err_lossy();
			case 'inline-empty':
				return m.routing_singbox_ruleset_err_inline_empty();
			case 'list-empty':
				return m.routing_singbox_ruleset_err_list_empty();
			case 'no-lines':
				return m.routing_singbox_ruleset_err_no_lines();
			default:
				return '';
		}
	});
	let inlineModeBusy = $state(false);
	/** Geo/list-parse or JSON→list serializer messages shown after switching Список ↔ JSON */
	let inlineTabConvertWarnings = $state<string[]>([]);

	async function switchInlineMode(next: 'list' | 'json'): Promise<void> {
		if (next === inlineMode || inlineModeBusy) return;
		error = '';
		errorKind = '';
		inlineTabConvertWarnings = [];
		if (type !== 'inline') {
			inlineMode = next;
			return;
		}
		inlineModeBusy = true;
		try {
			if (next === 'json' && inlineMode === 'list') {
				if (isInlineRuleListEmpty(rulesList)) {
					rulesJson = DEFAULT_RULES_JSON;
					inlineMode = 'json';
					return;
				}

				const { text: expanded, warnings: geoWarn } = await expandGeoLinesInInput(
					rulesList,
					async (kind, tag) => {
						const res = await api.expandGeoTag(kind, tag);
						return res.lines;
					},
				);
				const parsed = parseInlineRuleList(expanded);
				if (parsed.errors.length > 0) {
					error = parsed.errors.join('\n');
					return;
				}
				rulesJson =
					parsed.rules.length === 0 ? '[]' : JSON.stringify(parsed.rules, null, 2);
				inlineTabConvertWarnings = [...geoWarn, ...parsed.warnings];
				inlineMode = 'json';
				return;
			}
			if (next === 'list' && inlineMode === 'json') {
				const trimmed = rulesJson.trim();
				if (trimmed === '') {
					rulesList = '';
					inlineMode = 'list';
					return;
				}
				let arr: unknown;
				try {
					arr = JSON.parse(rulesJson);
				} catch (e) {
					errorKind = 'json-invalid';
					errorArg = (e as Error).message;
					return;
				}
				if (!Array.isArray(arr)) {
					errorKind = 'json-array';
					return;
				}
				const typed = arr as Record<string, unknown>[];
				rulesList = stringifyInlineRuleList(typed);
				const lossy = analyzeInlineRuleListLossy(typed);
				inlineTabConvertWarnings = lossy.issues;
				inlineMode = 'list';
				return;
			}
			inlineMode = next;
		} finally {
			inlineModeBusy = false;
		}
	}

	$effect(() => {
		if (type !== 'inline') inlineTabConvertWarnings = [];
	});

	$effect(() => {
		if (type !== 'geosite' && type !== 'geoip') return;
		void (async () => {
			geoFilesLoading = true;
			try {
				geoFiles = (await api.getGeoFiles()) ?? [];
			} catch {
				geoFiles = [];
			} finally {
				geoFilesLoading = false;
			}
		})();
	});

	const isDatType = $derived(type === 'geosite' || type === 'geoip');
	const datKind = $derived(type === 'geoip' ? 'geoip' : 'geosite');
	const datFiles = $derived(
		isDatType ? geoFiles.filter((g) => g.type === datKind).map((g) => g.path) : [],
	);

	const inlineLossyAnalysis = $derived.by(() => {
		if (!ruleSet || ruleSet.type !== 'inline') return { lossy: false, issues: [] as string[] };
		return analyzeInlineRuleListLossy(ruleSet.rules);
	});

	// Default rulesJson template for new rule sets (must match $state initializer above)
	const DEFAULT_RULES_JSON = `[
  {
    "domain_suffix": [
      "example.com"
    ]
  }
]`;

	// Snapshot initial state for isDirty detection
	let initialInlineMode: 'list' | 'json' = $state('list');
	let initialType: RuleSetFormType = $state('remote');
	let initialFormat: 'binary' | 'source' = $state('binary');
	let initialTag = $state('');
	let initialUrl = $state('');
	let initialUpdateInterval = $state('24h');
	let initialDownloadDetour = $state('');
	let initialPath = $state('');
	let initialRulesList = $state('');
	let initialRulesJson = $state('');
	let initialSelectedGeoTags = $state<string[]>([]);

	const formResetKey = $derived(`${isEditing ? 'edit' : 'create'}:${ruleSet?.tag ?? ''}`);

	$effect(() => {
		void formResetKey;

		const dat = ruleSet ? datInfo(ruleSet) : null;
		const nextType: RuleSetFormType = dat?.kind ?? ruleSet?.type ?? 'remote';
		const nextFormat: 'binary' | 'source' = ruleSet?.format ?? 'binary';
		const nextTag = ruleSet?.tag ?? '';
		const nextUrl = ruleSet?.url ?? '';
		const nextUpdateInterval = ruleSet?.update_interval ?? '24h';
		const nextDownloadDetour = ruleSet?.download_detour ?? '';
		const nextPath = ruleSet?.path ?? '';
		const nextRulesJson = ruleSet?.rules?.length
			? JSON.stringify(ruleSet.rules, null, 2)
			: DEFAULT_RULES_JSON;
		const nextLossyAnalysis =
			ruleSet?.type === 'inline'
				? analyzeInlineRuleListLossy(ruleSet.rules)
				: { lossy: false, issues: [] as string[] };
		const nextInlineMode: 'list' | 'json' =
			ruleSet?.type === 'inline' && ruleSet?.rules?.length && nextLossyAnalysis.lossy
				? 'json'
				: 'list';
		const nextRulesList =
			nextType === 'inline' && ruleSet?.rules?.length
				? stringifyInlineRuleList(ruleSet.rules)
				: '';

		type = nextType;
		format = nextFormat;
		tag = nextTag;
		url = nextUrl;
		updateInterval = nextUpdateInterval;
		downloadDetour = nextDownloadDetour;
		path = nextPath;
		rulesJson = nextRulesJson;
		inlineMode = nextInlineMode;
		rulesList = nextRulesList;
		selectedGeoTags = dat?.tags ?? [];

		initialType = nextType;
		initialFormat = nextFormat;
		initialTag = nextTag;
		initialUrl = nextUrl;
		initialUpdateInterval = nextUpdateInterval;
		initialDownloadDetour = nextDownloadDetour;
		initialPath = nextPath;
		initialRulesJson = nextRulesJson;
		initialInlineMode = nextInlineMode;
		initialRulesList = nextRulesList;
		initialSelectedGeoTags = dat?.tags ?? [];

		error = '';
		errorKind = '';
		busy = false;
		inlineTabConvertWarnings = [];
	});

	const isDirty = $derived.by(() => {
		return (
			type !== initialType ||
			format !== initialFormat ||
			tag !== initialTag ||
			url !== initialUrl ||
			updateInterval !== initialUpdateInterval ||
			downloadDetour !== initialDownloadDetour ||
			path !== initialPath ||
			inlineMode !== initialInlineMode ||
			rulesList !== initialRulesList ||
			rulesJson !== initialRulesJson ||
			selectedGeoTags.join('\n') !== initialSelectedGeoTags.join('\n')
		);
	});

	function toggleGeoTag(pickedTag: string): void {
		if ((type !== 'geosite' && type !== 'geoip') || !pickedTag.trim()) return;
		const shouldUpdateRuleSetTag =
			tag.trim() === '' ||
			((type === 'geosite' || type === 'geoip') &&
				selectedGeoTags.length > 0 &&
				tag.trim() === standardDatRuleSetTag(type, selectedGeoTags));
		selectedGeoTags = selectedGeoTags.includes(pickedTag)
			? selectedGeoTags.filter((t) => t !== pickedTag)
			: [...selectedGeoTags, pickedTag];
		if (shouldUpdateRuleSetTag) tag = selectedGeoTags.length > 0 ? standardDatRuleSetTag(type, selectedGeoTags) : '';
	}

	function setType(next: RuleSetFormType): void {
		const wasDatKind = type === 'geosite' || type === 'geoip' ? type : null;
		type = next;
		if ((next === 'geosite' || next === 'geoip') && wasDatKind && wasDatKind !== next) {
			if (tag.trim() === standardDatRuleSetTag(wasDatKind, selectedGeoTags)) tag = '';
			selectedGeoTags = [];
		}
	}

	function standardDatRuleSetTag(kind: 'geosite' | 'geoip', pickedTags: string[]): string {
		// Краевые дефисы срезаны: без этого geo-тег, схлопнувшийся санитайзингом
		// в пустоту, дал бы «geosite--», который validateRuleSetTag отвергает
		// как лоссовый (F434, #941) — форма из нашего же генератора.
		return `${kind}-${pickedTags.join('-')}`
			.toLowerCase()
			.replace(/[^a-z0-9._-]+/g, '-')
			.replace(/^-+|-+$/g, '');
	}

	function savedRuleSetType(t: RuleSetFormType): SingboxRouterRuleSet['type'] {
		return t === 'geosite' || t === 'geoip' ? 'remote' : t;
	}

	async function save(): Promise<void> {
		busy = true;
		error = '';
		errorKind = '';
		try {
			const cleanTag = tag.trim();
			const tagErr = validateRuleSetTag(cleanTag, savedRuleSetType(type));
			if (tagErr) {
				error = tagErr;
				busy = false;
				return;
			}
			if (isDatType && selectedGeoTags.length === 0) {
				errorKind = 'geo-tag';
				busy = false;
				return;
			}
			if (type === 'remote' && !url.trim()) {
				errorKind = 'url';
				busy = false;
				return;
			}
			if (type === 'local' && !path.trim()) {
				errorKind = 'path';
				busy = false;
				return;
			}

			let parsedRules: Record<string, unknown>[] | undefined;
			if (type === 'inline') {
				if (isEditing && inlineMode === 'list' && inlineLossyAnalysis.lossy) {
					errorKind = 'lossy';
					busy = false;
					return;
				}
				if (inlineMode === 'json') {
					try {
						const parsed = JSON.parse(rulesJson);
						if (!Array.isArray(parsed) || parsed.length === 0) {
							errorKind = 'inline-empty';
							busy = false;
							return;
						}
						parsedRules = parsed as Record<string, unknown>[];
					} catch (e) {
						errorKind = 'json-invalid';
					errorArg = (e as Error).message;
						busy = false;
						return;
					}
				} else {
					if (isInlineRuleListEmpty(rulesList)) {
						errorKind = 'list-empty';
						busy = false;
						return;
					}
					const { text: expanded, warnings: geoWarn } = await expandGeoLinesInInput(
						rulesList,
						async (kind, tag) => (await api.expandGeoTag(kind, tag)).lines,
					);
					const parsed = parseInlineRuleList(expanded);
					if (parsed.errors.length > 0) {
						error = parsed.errors.join('\n');
						busy = false;
						return;
					}
					if (parsed.rules.length === 0) {
						errorKind = 'no-lines';
						busy = false;
						return;
					}
					parsedRules = parsed.rules;
				}
			}

			let builtUrl = url.trim();
			if (isDatType) {
				const res = await api.singboxRouterDatRuleSetURL(datKind, selectedGeoTags);
				builtUrl = res.url;
			}

			const savedType = savedRuleSetType(type);
			const built: SingboxRouterRuleSet = {
				tag: cleanTag,
				type: savedType,
				format: savedType === 'inline' ? undefined : isDatType ? 'binary' : format,
				url: savedType === 'remote' ? builtUrl : undefined,
				update_interval: savedType === 'remote' ? (isDatType ? '24h' : updateInterval) : undefined,
				download_detour: type === 'remote' && downloadDetour ? downloadDetour : undefined,
				path: savedType === 'local' ? path.trim() : undefined,
				rules: savedType === 'inline' ? parsedRules : undefined,
			};
			await onSave(built);
		} catch (e) {
			error = failureText(m.save_error_title(), e);
		} finally {
			busy = false;
		}
	}
</script>

<SingboxSettingsModal
	title={ruleSet ? m.routing_singbox_ruleset_edit_title() : m.routing_singbox_ruleset_new_title()}
	onClose={onClose}
	hasUnsavedChanges={() => isDirty}
>
	<div class="form">
		<div class="field">
			<div class="lbl">{m.routing_singbox_outbound_type()}</div>
			{#if isEditing}
				<div class="ro-badge" aria-label={m.routing_singbox_ruleset_type_readonly_aria()}>{typeLabel}</div>
			{:else}
				<SegmentedControl
					value={type}
					options={typeOptions}
					ariaLabel={m.routing_singbox_ruleset_type_aria()}
					onchange={(next) => setType(next)}
				/>
			{/if}
		</div>

		<label class="field">
			<div class="lbl">{m.routing_singbox_outbound_tag_label()}</div>
			<input bind:value={tag} placeholder="geosite-example" />
			{#if isEditing}
				<div class="hint">{m.routing_singbox_ruleset_rename_hint()}</div>
			{:else}
				<div class="hint">{m.routing_singbox_ruleset_srs_hint()}</div>
			{/if}
		</label>

		{#if type !== 'inline' && !isDatType}
			<label class="field">
				<div class="lbl">{m.routing_singbox_ruleset_format()}</div>
				{#if isEditing}
					<div class="ro-badge" aria-label={m.routing_singbox_ruleset_format_readonly_aria()}>{formatLabel}</div>
				{:else}
					<SegmentedControl
						value={format}
						options={formatOptions}
						ariaLabel={m.routing_singbox_ruleset_format_aria()}
						onchange={(next) => (format = next)}
					/>
				{/if}
			</label>
		{/if}

		{#if type === 'remote'}
			<label class="field">
				<div class="lbl">{m.routing_singbox_ruleset_url_label()}</div>
				<input bind:value={url} placeholder="https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-example.srs" />
			</label>

			<label class="field">
				<div class="lbl">{m.routing_singbox_ruleset_update_interval()}</div>
				<Dropdown bind:value={updateInterval} options={UPDATE_INTERVAL_OPTIONS} fullWidth />
			</label>

			<div class="field highlight">
				<div class="lbl">{m.routing_singbox_ruleset_detour_label()}</div>
				<Dropdown bind:value={downloadDetour} options={downloadDetourOptions} fullWidth />
				<div class="hint">
					{m.routing_singbox_ruleset_detour_hint()}
				</div>
			</div>
		{:else if isDatType}
			<div class="field dat-picker-field">
				<div class="dat-picker-head">
					<div>
						<div class="lbl">{m.routing_singbox_ruleset_dat_tags({ type })}</div>
						<div class="hint">{m.routing_singbox_ruleset_dat_hint()}</div>
					</div>
				</div>
				{#if selectedGeoTags.length > 0}
					<div class="selected-geo-list" aria-label={m.routing_singbox_ruleset_dat_selected_aria({ type })}>
						{#each selectedGeoTags as geoTag}
							<button type="button" class="selected-geo" onclick={() => toggleGeoTag(geoTag)}>
								<code>{datKind}:{geoTag}</code>
								<span aria-hidden="true">×</span>
							</button>
						{/each}
					</div>
				{:else if geoFilesLoading}
					<div class="hint">{m.routing_singbox_ruleset_dat_loading()}</div>
				{:else if datFiles.length === 0}
					<div class="hint">{m.routing_singbox_ruleset_dat_none({ type })}</div>
				{/if}
				{#if datFiles.length > 0}
					<GeoTagPicker
						kind={datKind}
						files={datFiles}
						selected={selectedGeoTags}
						compact
						onToggle={toggleGeoTag}
					/>
				{/if}
				<div class="hint">remote · binary .srs · 24h · direct</div>
			</div>
		{:else if type === 'local'}
			<label class="field">
				<div class="lbl">{m.routing_singbox_ruleset_path_label()}</div>
				<input bind:value={path} placeholder="/opt/etc/awg-manager/singbox/config.d/rule-sets/my.srs" />
				<div class="hint">{m.routing_singbox_ruleset_path_hint()}</div>
			</label>
		{:else}
			<div class="field">
				<div class="lbl">{m.routing_singbox_ruleset_input_format()}</div>
				<SegmentedControl
					value={inlineMode}
					options={inlineModeOptions}
					ariaLabel={m.routing_singbox_ruleset_input_format_aria()}
					disabled={inlineModeBusy}
					onchange={(next) => void switchInlineMode(next)}
				/>
				{#if inlineTabConvertWarnings.length > 0}
					<div class="parse-messages parse-messages-warning">
						<div class="parse-messages-title">{m.routing_singbox_ruleset_mode_switch()}</div>
						<ul>
							{#each inlineTabConvertWarnings as msg}
								<li>{msg}</li>
							{/each}
						</ul>
					</div>
				{/if}
			</div>

			{#if inlineMode === 'list'}
				<div class="field field-editor">
					{#if isEditing && inlineLossyAnalysis.lossy}
						<div class="parse-messages parse-messages-warning">
							<div class="parse-messages-title">{m.routing_singbox_ruleset_lossy_title()}</div>
							<ul>
								<li>{m.routing_singbox_ruleset_err_lossy()}</li>
								{#each inlineLossyAnalysis.issues as issue}
									<li>{issue}</li>
								{/each}
							</ul>
						</div>
					{/if}
					<InlineRuleListEditor bind:value={rulesList} />
				</div>
			{:else}
				<label class="field field-editor">
					<div class="lbl">{m.routing_singbox_ruleset_rules_json()}</div>
					<div class="rules-editor rules-json-editor">
						<pre
							class="line-numbers"
							aria-hidden="true"
							bind:this={rulesJsonLineNumberGutter}
						>{rulesJsonLineNumbers}</pre>
						<div class="rules-editor-input">
							<SyntaxHighlightedTextarea
								bind:value={rulesJson}
								bind:textareaRef={rulesJsonTextarea}
								highlight={highlightJson}
								indentMode="json"
								wrap="pre-wrap"
								class="rules-json-ta"
								onscroll={syncRulesJsonLineNumbersScroll}
							/>
						</div>
					</div>
					<div class="hint">
						{m.routing_singbox_ruleset_advanced_hint()}
					</div>
				</label>
			{/if}
		{/if}

		{#if errorText}<div class="error">{errorText}</div>{/if}
	</div>

	{#snippet actions()}
		<Button variant="ghost" size="md" onclick={onClose} type="button">{m.common_cancel()}</Button>
		<Button
			variant="primary"
			size="md"
			onclick={save}
			disabled={busy || inlineModeBusy}
			loading={busy || inlineModeBusy}
			type="button"
		>
			{m.common_save()}
		</Button>
	{/snippet}
</SingboxSettingsModal>

<style>
	/* Read-only тип/формат на правке: набор уже создан, природу не меняем. */
	.ro-badge {
		display: inline-flex;
		align-items: center;
		align-self: flex-start;
		padding: 0.35rem 0.6rem;
		border-radius: 6px;
		background: var(--bg-secondary);
		border: 1px solid var(--border);
		color: var(--text);
		font-size: 0.85rem;
		font-weight: 600;
	}
	.dat-picker-field {
		padding: 0;
		background: transparent;
		border: none;
		border-radius: 0;
	}
	.dat-picker-head {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 0.75rem;
	}
	.selected-geo-list {
		display: flex;
		flex-wrap: wrap;
		gap: 0.35rem;
	}
	.selected-geo {
		display: flex;
		align-items: center;
		gap: 0.4rem;
		min-width: 0;
		padding: 0.35rem 0.5rem;
		border-radius: 4px;
		background: var(--bg-secondary);
		border: 1px solid var(--border);
		font-size: 0.72rem;
		color: var(--muted-text);
		cursor: pointer;
		font-family: inherit;
	}
	.selected-geo:hover {
		border-color: var(--danger, #dc2626);
	}
	.selected-geo code {
		min-width: 0;
		overflow-wrap: anywhere;
		color: var(--text);
	}
	.selected-geo span {
		color: var(--muted-text);
		font-size: 0.85rem;
		line-height: 1;
	}
	.rules-json-editor {
		background: var(--sbr-control-bg, var(--bg-tertiary, var(--bg)));
		border: 1px solid var(--sbr-control-border, var(--border));
		border-radius: var(--sbr-control-radius, 4px);
		width: 100%;
		box-sizing: border-box;
		height: calc(10 * 1.45em + 1rem);
	}

	.rules-json-editor:focus-within {
		border-color: var(--accent, #3b82f6);
	}

	.rules-editor {
		display: grid;
		grid-template-columns: auto 1fr;
		height: 16rem;
		min-height: 8rem;
		max-height: min(70vh, 36rem);
		resize: vertical;
		overflow: hidden;
		min-width: 0;
		align-items: stretch;
		background: var(--sbr-control-bg, var(--bg-tertiary, var(--bg)));
		border: 1px solid var(--sbr-control-border, var(--border));
		border-radius: var(--sbr-control-radius, 4px);
	}
	.line-numbers {
		margin: 0;
		padding: 0.5rem 0.45rem 0.5rem 0.55rem;
		border-right: 1px solid var(--sbr-control-border, var(--border));
		background: color-mix(in srgb, var(--sbr-control-bg, var(--bg-tertiary, var(--bg))) 85%, var(--sbr-control-border, var(--border)));
		color: var(--muted-text);
		font-family: ui-monospace, monospace;
		font-size: 0.8rem;
		line-height: 1.45;
		text-align: right;
		user-select: none;
		overflow: hidden;
		min-width: 2.25rem;
		white-space: pre;
		height: 100%;
		box-sizing: border-box;
	}
	.rules-editor-input {
		min-width: 0;
		min-height: 0;
		height: 100%;
		padding: 0.5rem 0.6rem;
		box-sizing: border-box;
	}

	.rules-editor-input :global(.shl-stack) {
		font-family: ui-monospace, monospace;
		font-size: 0.8rem;
		line-height: 1.45;
	}

	.rules-json-editor :global(.shl-stack) {
		font-family: ui-monospace, monospace;
		font-size: 0.8rem;
		line-height: 1.45;
	}

</style>
