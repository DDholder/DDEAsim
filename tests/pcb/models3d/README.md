# EKA 样板的三维模型来源与复核

[MCU_PSU.kicad_pcb](../EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb) 的 101 个模型引用涉及 23 种相对路径。[manifest.json](manifest.json) 逐项记录板上原路径、位号、来源类别、渲染键、原件字节数及 SHA-256。清单只统计板文件中显式声明的模型。没有声明模型的器件，例如由预览脚本另行构造的 DFN5×6-8L，不计入这 101 个实例。

|来源|种数|实例数|处理方式|
|---|---:|---:|---|
|[KiCad 6.0.11](https://gitlab.com/kicad/libraries/kicad-packages3D/-/tree/417c4ea884a0d1501061f511730604890bbb0a35)|11|80|按 `${KICAD6_3DMODEL_DIR}` 后的路径保留 WRL 原始字节|
|[KiCad 9.0.5](https://gitlab.com/kicad/libraries/kicad-packages3D/-/tree/8d4d448a87af2e1faa832284e17fc0d40aac489c)|10|19|按 `${KICAD9_3DMODEL_DIR}` 后的路径保留 WRL 原始字节|
|[KiCad 晶振 STEP](https://gitlab.com/kicad/libraries/kicad-packages3D/-/commit/66be7f6b0b52a8040093d67767ea82512ebe2c10)|1|1|Y1 保留 [STEP 原件](Crystal.3dshapes/Crystal_SMD_2016-4Pin_2.0x1.6mm.step)，由 DDEAsim 转换出同名 WRL|
|Keystone 3517 保险丝夹|1|1|F1 由 DDEAsim 依据安装图和板上焊盘参数建模，GLB 键为 `Keystone-3517`，未引入第三方 CAD 文件|

在 KiCad 官方模型库的 6.0.11、7.0.11、8.0.8、9.0.0、9.0.5、9.0.9 标签和默认分支路径历史中，均未找到 Y1 和 F1 对应的 WRL。Y1 使用后来新增的官方 2016 四脚晶振模型。F1 使用 [Keystone 3517 产品资料](https://www.keyelco.com/product.cfm/product_id/354) 和 [安装图 1](https://beta.keyelco.com/userAssets/file/M65-fuse-mountinglayout.pdf#page=1)，双夹中心位置按板文件四个孔的坐标确定，包含示意性的 5 × 20 mm 管体。预览用于识别器件和检查布局。夹片曲率、管体及外观不作为装配公差、热分析或安规验证依据。

### 未绑定模型的封装

Q101、Q201 的 [AONS66406](https://www.aosmd.com/products/mosfets/medium-voltage-mosfets-40v-400v/aons66406) 和 Q102、Q202 的 [AON6144](https://www.aosmd.com/products/mosfets/medium-voltage-mosfets-40v-400v/aon6144) 使用 DFN5×6-8L。DDEAsim 依据封装尺寸和板上 1.27 mm 焊脚节距生成壳体、裸露焊盘、引脚与一脚标记，共用 `DFN5x6-8L` 网格。该网格和 F1 均在装配清单中标注“尺寸建模”，不代表厂家提供的精密机械模型。

计入上述四只元件后，24 种三维模型覆盖 105 个实体位号。另有 7 个铜桥、3 个图形与 4 个安装孔，保留板面几何，不附加器件外壳。

## 授权与署名

KiCad 原始模型由 KiCad 社区及文件内署名的贡献者提供。按 [KiCad 库许可](https://www.kicad.org/libraries/license/) 和 [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/legalcode) 分发。项目设计例外的完整条款见上游 [LICENSE.md](LICENSE.md)。本目录作为模型合集分发，KiCad 文件、转换生成的晶振 WRL 以及由这些模型生成的 GLB 网格均保留相同许可、上游署名和免责声明。再分发模型合集或修改后的版本时请保留这些资料并说明改动。

三份固定提交的根许可与 [CREDITS.md](CREDITS.md) 各自内容完全相同，目录中各保留一份，清单分别列出每版的上游地址。[credits/](credits/) 按库版本和封装系列保存上游的 11 份分类署名原件。对应版本的 TerminalBlock_Phoenix 和 Crystal 目录没有单独的分类署名文件，原模型内的版权说明已保留。`.gitattributes` 禁用上游原件及转换模型的自动换行改写。

[build3d.mjs](../../../ui/packages/pcb/scripts/build3d.mjs) 在构建时读取本地模型，按 1 WRL 单位等于 2.54 mm 缩放，转换为带顶点色、法线与输入摘要的 [GLB](../../../ui/packages/pcb/src/ekaModels.glb)，并创建尺寸建模的网格。浏览器预览无需从网络下载模型，无需解析板文件中提供的外部文件路径。

## 在源码工作树复核

以下命令在仓库根目录运行。便携包提供模型和归属资料，复核脚本随源码提供。前两项仅使用 Python 标准库。

```powershell
python -B tests/pcb/models3d/verify.py --glb
python -B tests/pcb/models3d/verify.py --online
```

第一项离线核对板文件摘要、模型路径、位号、VRML 文件头、三角面索引、有限坐标、几何包围盒和清单。附加的 `--glb` 检查每种引用对应唯一 GLB 网格，并比对 22 个 WRL 输入摘要。第二项通过 GitLab 项目 21604637 的文件 API，对照固定提交，逐个核对上游路径、文件大小、SHA-256 和原始字节。两项都不会写入文件。

需要重新生成 Y1 时，在单独 Python 环境中执行以下命令。复现环境为 Windows x64、CPython 3.12、Open CASCADE Python 绑定 7.9.3.0。

```powershell
python -m pip install --only-binary=:all: cadquery-ocp-novtk==7.9.3.0
python -B tests/pcb/models3d/convert_crystal.py
python -B tests/pcb/models3d/verify.py --glb
```

转换前锁定 STEP 摘要和工具版本。脚本读取 XCAF 的逐面颜色并恢复位置及法向，使用 0.008 mm 绝对弦差和 0.48 rad 角差单线程三角化，保留 168 个曲面、4 种颜色，得到 5,328 个三角形。包围盒为 2.00 × 1.60 × 0.93 mm，底面位于 Z = 0。WRL 输出 SHA-256 为 `2835edab1340eb34deaddae6a8985e8b80c5f212af2da9c46bfb70240c46993c`。
