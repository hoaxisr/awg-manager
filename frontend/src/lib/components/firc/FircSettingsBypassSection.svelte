<script lang="ts">
  import { m } from '$lib/i18n';
  import type { FircExtConfig } from '$lib/types/firc';
  import { Toggle } from '$lib/components/ui';

  interface Props {
    extConfig: FircExtConfig;
  }

  let { extConfig = $bindable() }: Props = $props();

  const UNSYNCED = Symbol();
  let lastSyncedPorts: unknown = UNSYNCED;
  let lastSyncedSubnets: unknown = UNSYNCED;
  let lastSyncedDomains: unknown = UNSYNCED;

  let portsText = $state('');
  let subnetsText = $state('');
  let domainsText = $state('');

  $effect.pre(() => {
    if (extConfig.bypassExtraPorts !== lastSyncedPorts) {
      lastSyncedPorts = extConfig.bypassExtraPorts;
      portsText = (extConfig.bypassExtraPorts ?? []).join(', ');
    }
    if (extConfig.bypassExtraSubnets !== lastSyncedSubnets) {
      lastSyncedSubnets = extConfig.bypassExtraSubnets;
      subnetsText = (extConfig.bypassExtraSubnets ?? []).join(', ');
    }
    if (extConfig.bypassDomains !== lastSyncedDomains) {
      lastSyncedDomains = extConfig.bypassDomains;
      domainsText = (extConfig.bypassDomains ?? []).join(', ');
    }
  });

  function isPresetEnabled(id: string): boolean {
    return (extConfig.bypassPresets ?? []).includes(id);
  }

  function setPresetEnabled(id: string, enabled: boolean) {
    const cur = extConfig.bypassPresets ?? [];
    const next = enabled
      ? cur.includes(id)
        ? cur
        : [...cur, id]
      : cur.filter((x) => x !== id);
    extConfig.bypassPresets = next;
    extConfig.bypassConfigured = true;
  }

  function updatePortsInput(raw: string) {
    portsText = raw;
    extConfig.bypassExtraPorts = raw
      .split(/[,;\n]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    lastSyncedPorts = extConfig.bypassExtraPorts;
    extConfig.bypassConfigured = true;
  }

  function updateSubnetsInput(raw: string) {
    subnetsText = raw;
    extConfig.bypassExtraSubnets = raw
      .split(/[\s,;]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    lastSyncedSubnets = extConfig.bypassExtraSubnets;
    extConfig.bypassConfigured = true;
  }

  function updateDomainsInput(raw: string) {
    domainsText = raw;
    extConfig.bypassDomains = raw
      .split(/[\s,;]+/)
      .map((s) => s.trim().replace(/^\.+/, '').toLowerCase())
      .filter(Boolean);
    lastSyncedDomains = extConfig.bypassDomains;
    extConfig.bypassConfigured = true;
  }
</script>

<section class="sec">
  <div class="sec-cap">{m.firc_settings_bypass_title()}</div>
  <span class="hint">{m.firc_settings_bypass_hint()}</span>

  <div class="field-row">
    <div class="field-row-text">
      <span class="lbl">{m.firc_settings_bypass_vowifi()}</span>
      <span class="hint">{m.firc_settings_bypass_vowifi_hint()}</span>
    </div>
    <Toggle
      checked={isPresetEnabled('vowifi')}
      onchange={(v) => setPresetEnabled('vowifi', v)}
      ariaLabel={m.firc_settings_bypass_vowifi()}
    />
  </div>

  <div class="field-row">
    <div class="field-row-text">
      <span class="lbl">{m.firc_settings_bypass_l2tp()}</span>
      <span class="hint">{m.firc_settings_bypass_l2tp_hint()}</span>
    </div>
    <Toggle
      checked={isPresetEnabled('l2tp')}
      onchange={(v) => setPresetEnabled('l2tp', v)}
      ariaLabel={m.firc_settings_bypass_l2tp()}
    />
  </div>

  <div class="field-row">
    <div class="field-row-text">
      <span class="lbl">{m.firc_settings_bypass_ntp()}</span>
      <span class="hint">{m.firc_settings_bypass_ntp_hint()}</span>
    </div>
    <Toggle
      checked={isPresetEnabled('ntp')}
      onchange={(v) => setPresetEnabled('ntp', v)}
      ariaLabel={m.firc_settings_bypass_ntp()}
    />
  </div>

  <div class="field-row">
    <div class="field-row-text">
      <span class="lbl">{m.firc_settings_bypass_smb()}</span>
      <span class="hint">{m.firc_settings_bypass_smb_hint()}</span>
    </div>
    <Toggle
      checked={isPresetEnabled('netbios-smb')}
      onchange={(v) => setPresetEnabled('netbios-smb', v)}
      ariaLabel={m.firc_settings_bypass_smb()}
    />
  </div>

  <div class="field-grid-2">
    <div class="field">
      <label class="lbl" for="firc-bypass-ports">{m.firc_settings_bypass_ports_label()}</label>
      <input
        id="firc-bypass-ports"
        class="inp mono"
        type="text"
        placeholder="51820 UDP, 8000-9000 TCP"
        value={portsText}
        oninput={(e) => updatePortsInput((e.currentTarget as HTMLInputElement).value)}
      />
    </div>
    <div class="field">
      <label class="lbl" for="firc-bypass-subnets">{m.firc_settings_bypass_subnets_label()}</label>
      <input
        id="firc-bypass-subnets"
        class="inp mono"
        type="text"
        placeholder="192.168.50.0/24, 1.2.3.4"
        value={subnetsText}
        oninput={(e) => updateSubnetsInput((e.currentTarget as HTMLInputElement).value)}
      />
    </div>
  </div>

  <div class="field">
    <label class="lbl" for="firc-bypass-domains">{m.firc_settings_bypass_domains_label()}</label>
    <input
      id="firc-bypass-domains"
      class="inp mono"
      type="text"
      placeholder="epdg.example.com, operator.net"
      value={domainsText}
      oninput={(e) => updateDomainsInput((e.currentTarget as HTMLInputElement).value)}
    />
    <span class="hint">{m.firc_settings_bypass_domains_hint()}</span>
  </div>
</section>

<style>
  .sec {
    background: var(--bg-secondary);
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
    max-width: 100%;
    box-sizing: border-box;
    overflow: hidden;
  }

  .sec-cap {
    font-size: 13px;
    font-weight: 700;
    color: var(--text-primary);
    letter-spacing: 0.01em;
    margin-bottom: 2px;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    max-width: 100%;
  }

  .field-grid-2 {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
    min-width: 0;
    max-width: 100%;
  }

  @media (max-width: 560px) {
    .field-grid-2 {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  .field-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 6px 0;
    border-top: 1px solid rgba(255, 255, 255, 0.04);
    min-width: 0;
    max-width: 100%;
  }

  .field-row-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    flex: 1 1 auto;
  }

  .lbl {
    font-size: 12px;
    font-weight: 500;
    color: var(--text-primary);
  }

  .inp {
    padding: 7px 10px;
    background: var(--bg-tertiary);
    border: 1px solid var(--border);
    border-radius: 6px;
    color: var(--text-primary);
    font-size: 12px;
    width: 100%;
    max-width: 100%;
    min-width: 0;
    box-sizing: border-box;
    transition: border-color 0.15s;
  }

  .inp:focus {
    outline: none;
    border-color: var(--accent);
  }

  .mono {
    font-family: var(--font-mono);
  }

  .hint {
    font-size: 11px;
    color: var(--text-secondary);
    line-height: 1.4;
  }
</style>
