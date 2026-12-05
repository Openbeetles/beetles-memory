# Beetle Memory Console — UI 设计规范

> 版本：9.0.0<br>
> 最后更新：2026-11-27<br>
> 风格基调：**Multi-Persona Skin Engine — 四套全维度异构人格皮肤（图标 · 核心装置 · 物理材质 · 角落小心机全量变形）**<br>
> 运行时真源：[`src/app.css`](src/app.css)

---

## 1. 四套全维度人格皮肤（Persona Skins）

切换皮肤通过根容器 `data-skin` 与组件 `skin` 属性协同驱动，同时改变 **图标隐喻体系、核心意识装置、几何切角/键程、排版字体、开关形态与角落小心机**（侧栏导航项文字严格紧贴图标统一左对齐、右侧计数胶囊等宽右对齐，禁止 `<button>` 默认居中导致参差不齐）：

| 皮肤 ID | 名称与世界观 | 专属核心装置 & 图标集 | 材质物理法则与角落小心机 |
|------|------|------|------|
| `liquid` | **流光液态（Liquid Glass）** | 流光玻璃意识球 + 超椭圆彩标图标集 | `22px~26px` 高饱和液态毛玻璃、顶部晶莹受光折边、无边框纯平色阶、空间流体极光 |
| `teenage` | **机械造物（Field Lab）** | OP-1 双轴磁带记忆飞轮 + 硬件工程图标集 | 阳极氧化铝面板、面板右上角微缩十字螺丝 `+`、3D 物理键程键帽、机械方滑块拨杆、分段式 VU 存储电平条 |
| `cyber` | **神经装甲（Tactical HUD）** | 八角 PRTS 战术相位雷达 & 脑电波 + 战术终端图标集 | `45°` 斜切装甲板 `clip-path`、全息微扫描线、右下角警戒三角 `◢`、菱形准星标题钉、加密信号柱 |
| `archive` | **浮生典藏（Ink Archive）** | 《降临》水墨圆环星象罗盘 + 东方手稿篆印图标集 | 暖宣纸底纹、宋刻人文衬线、古籍线装双细栏框、圆形月洞图标徽、朱砂方印徽标 `记` 与标题落款小印 |

---

## 2. 空间结构

```
[ Floating Liquid Glass Rail (244px) ]   [ Native Large-Title Topbar + Sanctum Capsule ]
  - Squircle Emblem + Beetle Memory        [ Liquid Consciousness Orb + Flat Lobe Tiles ]
  - Squircle Nav Groups                    [ Inset Grouped Lists | Engram Stream | Meter ]
  - Sync Pill & Segmented Theme Pod
```

---

## 3. 硬约束

1. 文案走 `lib/i18n.ts`；API 只走 `console-api.ts` / `api.ts`
2. 兼容 Tauri 桌面原生与 HTTP 静态双壳，保留 `.tauri` / `.macos` / `.windows`
3. 禁止第二套 memory 读写路径与虚假指标
