import { ApiError } from './client'

function withCause(error: ApiError): string {
  return error.cause ? `（${error.cause}）` : ''
}

export function getErrorMessage(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.details.length > 0) {
      return error.details.map((d) => `${d.field}: ${d.message}`).join('；')
    }
    switch (error.status) {
      case 400: return `请求无效：${error.message}`
      case 401: return '登录状态已失效，请重新登录'
      case 403: return '没有权限执行此操作'
      case 404: return '请求的资源不存在'
      case 409: return `操作冲突：${error.message}`
      case 413: return '请求内容过大，请精简后重试'
      case 422: return `参数校验失败：${error.message}`
      case 429: return '操作过于频繁，请稍后再试'
      case 502: return `上游服务异常：${error.message}${withCause(error)}`
      case 503: return `服务暂不可用：${error.message}${withCause(error)}`
      default: return `${error.message || '服务器内部错误'}${withCause(error)}`
    }
  }
  if (error instanceof TypeError) return '无法连接服务器，请检查服务是否启动'
  if (error instanceof Error) return error.message
  return '发生未知错误'
}
