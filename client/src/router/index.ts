import { createRouter, createWebHistory } from 'vue-router'
import { useSession } from '@/composables/useSession'

export const router = createRouter({
  history: createWebHistory(),
  routes: [
    {
      path: '/login',
      name: 'login',
      component: () => import('@/views/LoginView.vue'),
      meta: { public: true },
    },
    {
      path: '/',
      component: () => import('@/components/AppShell.vue'),
      children: [
        {
          path: '',
          name: 'home',
          component: () => import('@/views/HomeView.vue'),
        },
        {
          path: 'nodes',
          name: 'nodes',
          component: () => import('@/views/NodesView.vue'),
        },
        {
          path: 'rules',
          name: 'rules',
          component: () => import('@/views/RulesView.vue'),
        },
        {
          path: 'system',
          name: 'system',
          component: () => import('@/views/SystemView.vue'),
        },
        // Old deep links from the previous full panel keep working.
        { path: 'policy', redirect: '/rules' },
        { path: 'settings', redirect: '/system' },
        { path: 'proxies', redirect: '/nodes' },
        { path: 'connections', redirect: '/' },
        { path: 'logs', redirect: '/' },
        { path: 'config', redirect: '/rules' },
        { path: 'tasks', redirect: '/' },
      ],
    },
    { path: '/:pathMatch(.*)*', redirect: '/' },
  ],
})

router.beforeEach(async (to) => {
  if (to.meta.public) return true
  const { user, ensure } = useSession()
  await ensure()
  if (!user.value) {
    return { path: '/login', query: { redirect: to.fullPath } }
  }
  return true
})
