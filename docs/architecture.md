# MaaPetit 架构说明

- `interface.json`：MaaFramework v2 接口定义，声明 `petit_windows` 控制器、OCR 资源与 Python Agent 入口。
- `options/` 与 `tasks/`：模块化任务与配置项定义。
- `resource/`：OCR 模型（PP-OCRv6 small）与 Pipeline JSON 节点定义。
- `agent/`：Python Agent 扩展动作与识别器实现。
- `client/`：基于 Tauri 2 + React 的桌面图形界面。
- `scripts/` 与 `build/`：可复现构建、资源锁校验与发布打包工具链。
- agent/ort_ctypes.py：零依赖 ctypes 绑定 maafw/onnxruntime_maa.dll，为海岸 AI 提供纯 CPU ONNX Runtime 推理，加载失败自动回退 cv2.dnn。
