<script setup lang="ts">
/**
 * Shared node field set for the "add node" panel and the "edit node" dialog.
 * The parent owns the reactive form object; `idPrefix` keeps DOM ids unique
 * (`manual-*` in the add panel, `edit-*` in the dialog) so both forms can
 * coexist in the page without colliding.
 */
import { computed } from 'vue'
import InputText from 'primevue/inputtext'
import Password from 'primevue/password'
import Select from 'primevue/select'
import { FP_OPTIONS, MANUAL_TYPES, SS_METHODS, type ManualForm } from '@/api/simple'

const props = defineProps<{ form: ManualForm; idPrefix: string }>()

const securityOptions = [
  { label: 'TLS', value: 'tls' },
  { label: 'REALITY', value: 'reality' },
  { label: '不使用 TLS', value: 'none' },
]
const transportOptions = [
  { label: 'TCP', value: 'tcp' },
  { label: 'WebSocket', value: 'ws' },
  { label: 'gRPC', value: 'grpc' },
]
const typeOptions = MANUAL_TYPES

const needsUuid = computed(() => ['vless', 'vmess', 'tuic'].includes(props.form.type))
const needsPassword = computed(() => ['trojan', 'shadowsocks', 'hysteria2', 'tuic'].includes(props.form.type))
const optionalAuth = computed(() => ['socks', 'http'].includes(props.form.type))
const usesTls = computed(() => ['vless', 'vmess', 'trojan', 'hysteria2', 'tuic'].includes(props.form.type))
const tlsChoice = computed(() => ['vless', 'vmess'].includes(props.form.type))
const usesTransport = computed(() => ['vless', 'vmess'].includes(props.form.type))

function id(name: string): string {
  return `${props.idPrefix}-${name}`
}
</script>

<template>
  <div class="form-grid">
    <div class="field">
      <label class="field-label" :for="id('type')">协议类型</label>
      <Select :input-id="id('type')" v-model="form.type" :options="typeOptions" option-label="label" option-value="value" />
    </div>
    <div class="field">
      <label class="field-label" :for="id('tag')">名称</label>
      <InputText :id="id('tag')" v-model="form.tag" placeholder="如 HK-01（留空自动生成）" />
    </div>
    <div class="field">
      <label class="field-label" :for="id('server')">服务器地址<span class="req">*</span></label>
      <InputText :id="id('server')" v-model="form.server" placeholder="example.com 或 IP" spellcheck="false" />
    </div>
    <div class="field">
      <label class="field-label" :for="id('port')">端口<span class="req">*</span></label>
      <InputText
        :id="id('port')"
        :model-value="String(form.port)"
        placeholder="443"
        @update:model-value="(v: string | undefined) => (form.port = Number(v) || 0)"
      />
    </div>

    <div v-if="needsUuid" class="field">
      <label class="field-label" :for="id('uuid')">UUID<span class="req">*</span></label>
      <InputText :id="id('uuid')" v-model="form.uuid" placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx" spellcheck="false" />
    </div>
    <div v-if="needsPassword" class="field">
      <label class="field-label" :for="id('password')">密码<span class="req">*</span></label>
      <Password
        :input-id="id('password')"
        v-model="form.password"
        :feedback="false"
        toggle-mask
        :input-props="{ autocomplete: 'off' }"
        placeholder="密码"
      />
    </div>
    <div v-if="form.type === 'shadowsocks'" class="field">
      <label class="field-label" :for="id('method')">加密方式</label>
      <Select :input-id="id('method')" v-model="form.method" :options="SS_METHODS" option-label="label" option-value="value" />
    </div>
    <div v-if="optionalAuth" class="field">
      <label class="field-label" :for="id('username')">用户名（可选）</label>
      <InputText :id="id('username')" v-model="form.username" placeholder="username" />
    </div>
    <div v-if="form.type === 'vless'" class="field">
      <label class="field-label" :for="id('flow')">Flow（可选）</label>
      <InputText :id="id('flow')" v-model="form.flow" placeholder="xtls-rprx-vision" />
    </div>

    <div v-if="tlsChoice" class="field">
      <label class="field-label" :for="id('security')">传输加密</label>
      <Select :input-id="id('security')" v-model="form.security" :options="securityOptions" option-label="label" option-value="value" />
    </div>
    <div v-if="usesTls && (form.security !== 'none' || !tlsChoice)" class="field">
      <label class="field-label" :for="id('sni')">SNI / 服务器名称</label>
      <InputText :id="id('sni')" v-model="form.sni" placeholder="example.com" spellcheck="false" />
    </div>
    <template v-if="form.security === 'reality' && tlsChoice">
      <div class="field">
        <label class="field-label" :for="id('pbk')">Public Key<span class="req">*</span></label>
        <InputText :id="id('pbk')" v-model="form.pbk" placeholder="REALITY 公钥" spellcheck="false" />
      </div>
      <div class="field">
        <label class="field-label" :for="id('sid')">Short ID</label>
        <InputText :id="id('sid')" v-model="form.sid" placeholder="可选，如 ab12" spellcheck="false" />
      </div>
      <div class="field">
        <label class="field-label" :for="id('fp')">指纹（uTLS）</label>
        <Select :input-id="id('fp')" v-model="form.fp" :options="FP_OPTIONS" option-label="label" option-value="value" />
      </div>
    </template>

    <template v-if="usesTransport">
      <div class="field">
        <label class="field-label" :for="id('transport')">传输方式</label>
        <Select :input-id="id('transport')" v-model="form.transport" :options="transportOptions" option-label="label" option-value="value" />
      </div>
      <template v-if="form.transport === 'ws'">
        <div class="field">
          <label class="field-label" :for="id('path')">路径</label>
          <InputText :id="id('path')" v-model="form.path" placeholder="/ws" spellcheck="false" />
        </div>
        <div class="field">
          <label class="field-label" :for="id('host')">Host 头</label>
          <InputText :id="id('host')" v-model="form.host" placeholder="example.com" spellcheck="false" />
        </div>
      </template>
      <div v-if="form.transport === 'grpc'" class="field">
        <label class="field-label" :for="id('service')">gRPC Service Name</label>
        <InputText :id="id('service')" v-model="form.serviceName" placeholder="service" spellcheck="false" />
      </div>
    </template>
  </div>
</template>
