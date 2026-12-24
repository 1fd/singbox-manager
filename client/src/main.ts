import { createApp } from 'vue'
import PrimeVue from 'primevue/config'
import { definePreset } from '@primeuix/themes'
import Aura from '@primeuix/themes/aura'
import 'primeicons/primeicons.css'
import App from './App.vue'
import { router } from './router'
import './styles.css'
import './primevue.css'

// Aura's default primary is a bright emerald (#10b981). The panel's accent
// is the MaoFan teal (#18a3ba, text-safe #117a8c); overriding the primary
// ramp keeps PrimeVue components and the hand-written CSS on the same accent.
const BrandAura = definePreset(Aura, {
  semantic: {
    primary: {
      50: '#e6f6fa',
      100: '#c7ecf3',
      200: '#94dbe8',
      300: '#5cc4d8',
      400: '#2fb1c8',
      500: '#18a3ba',
      600: '#117a8c',
      700: '#0e6473',
      800: '#0d515d',
      900: '#0c434d',
      950: '#06272e',
    },
  },
})

createApp(App)
  .use(router)
  .use(PrimeVue, {
    theme: {
      preset: BrandAura,
      options: {
        darkModeSelector: false,
        cssLayer: false,
      },
    },
    ripple: true,
  })
  .mount('#app')
