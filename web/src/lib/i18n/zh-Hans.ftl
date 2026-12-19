# enzimOS Server web UI, English.

app-name = enzimOS 服务器

## Sign-in and setup

setup-title = 设置此服务器
setup-intro = 创建管理员账户。设置代码显示在连接到服务器的监视器上。
setup-code = 设置代码
setup-name = 用户名
setup-name-hint = 小写字母、数字、- 和 _
setup-password = 密码
setup-password-hint = 至少 12 个字符
setup-password-confirm = 重复密码
setup-submit = 创建管理员
setup-passwords-differ = 密码不同。
login-title = 登录 { $server }
login-name = 用户名
login-password = 密码
login-submit = 登录
login-code-title = 输入您的验证码
login-code-intro = 打开您的身份验证器应用程序并输入 { $server } 的代码。
login-code = 六位数代码或恢复代码
login-code-submit = 继续
login-back = 返回
sign-out = 退出登录

## Errors, by API error code

error-wrong-credentials = 名称或密码错误。
error-wrong-code = 代码错误。
error-too-many-attempts = 尝试次数太多。请在 { $seconds } 秒后重试。
error-sign-in-expired = 那花了太长时间。再次登录。
error-password-too-short = 至少使用 12 个字符。
error-invalid-name = 使用小写字母、数字、- 和 _，以字母开头。
error-forbidden = 该代码不是服务器屏幕上的代码。
error-already-set-up = 该服务器已经有管理员。请登录。
error-unreachable = 服务器没有应答。
error-generic = 出了点问题（{ $code }）。

## Navigation

nav-overview = 概览
nav-notifications = 通知
nav-group-system = 系统

## Overview

overview-title = 概览
overview-subtitle = { $server } · 竞选 { $uptime }
stat-cpu = 处理器
stat-cpu-detail = { $count ->
    [one]1 核
   *[other]{ $count } 核心
}· 加载{ $load }
stat-memory = 记忆
stat-memory-detail = { $total } 的 { $used }
stat-network = 网络
stat-network-value = ↓ { $down }/秒
stat-network-detail = ↑ 已发送 { $up }/s
stat-uptime = 跑步为
stat-storage = 存储
stat-storage-detail = { $size } 中的 { $used }{ $count ->
    [one]一池
   *[other]{ $count } 池
}
stat-storage-none = 还没有泳池
overview-apps = 应用程序
overview-apps-all = 所有应用程序
overview-app-open = 打开{ $name }
overview-app-start = 开始 { $name }
overview-app-stop = 停止{ $name }
overview-pools = 泳池
overview-pools-all = 管理池
overview-pool-free = { $free } 不含 { $size }
overview-disks-all = 所有磁盘
overview-disks-summary = { $count ->
    [one]一张盘
   *[other]{ $count } 磁盘
}, { $healthy } 健康
overview-disks-fine = 没有磁盘需要注意
disks-title = 磁盘
disks-description = 该服务器中的每个磁盘以及 SMART 报告的内容。
disks-empty = 未找到磁盘。
disks-unavailable = 目前无法获得磁盘详细信息。
disk-subtitle = { $device } · { $size } { $transport } { $kind }{ $temperature ->
    [none] {""}
   *[other]{" "}· { $temperature } °C
}
disk-kind-hdd = 硬盘
disk-kind-ssd = SSD
health-good = 健康
health-attention = 需要注意
health-failing = 失败
health-unknown = 无智能数据
notifications-title = 通知
notifications-empty = 没什么新意的。磁盘警告和其他事件出现在此处。
notifications-mark-read = 全部标记为已读
notification-unread = 未读

## Durations

uptime-days = { $days ->
    [one]1天
   *[other]{ $days } 天
}, { $hours ->
    [one]1小时
   *[other]{ $hours } 小时
}
uptime-hours = { $hours ->
    [one]1小时
   *[other]{ $hours } 小时
}, { $minutes } 分钟
uptime-minutes = { $minutes } 分钟

## Common

cancel = 取消
close = 关闭
loading = 正在加载…
name-hint = 小写字母、数字、- 和 _
name-invalid = 以小写字母开头；然后使用小写字母、数字、- 和 _。

## Storage and users navigation

nav-group-storage = 存储
nav-disks = 磁盘
pools-view = 显示
pools-tab = 泳池 ({ $count })
disks-tab = 磁盘 ({ $count })
nav-pools = 泳池
nav-shares = 股份
nav-snapshots = 快照
nav-import = 导入
nav-files = 文件
nav-users = 用户
storage-unavailable = 存储信息不可用

## Reviewing a change

change-review = 检查
change-back = 返回
change-planning = 检查磁盘…
change-running = 在职的…
change-review-again = 再次审核
change-failed-unchanged = 一切都没有改变。再次查看以查看服务器现在发现了什么。
change-failed-partial = 更改已经开始，并且可能不完整。检查磁盘，然后再次检查。
change-failed-unknown = 改变还没有结束。检查结果，然后再次查看。
step-checking-disks = 检查磁盘是否是您检查过的磁盘…
step-creating = 创造……
step-importing = 导入只读…
step-mounting = 安装只读…
step-merging = 合并文件夹…
step-sharing = 分享…
step-unsharing = 停止股票…
step-unmounting = 正在卸载…
step-configuring = 配置…
step-erasing = 正在擦除奇偶校验磁盘…
step-formatting = 正在格式化…
step-syncing = 计算奇偶校验；在大磁盘上这可能需要几个小时……
step-replacing = 更换…
step-resilvering = 将数据复制到新磁盘上；这可能需要几个小时……
step-balancing = 再次镜像一切……
step-replace-format = 正在格式化新磁盘…
step-replace-rebuild = 从奇偶校验重建文件；这可能需要几个小时……
step-replace-check = 检查重建的文件…
step-replace-sync = 正在更新奇偶校验…
plan-erases = 这些磁盘上的所有内容都将被删除。检查序列号是否与您要使用的磁盘匹配。
plan-erases-parity = { $serial } 上旧的 Unraid 奇偶校验被删除。数据磁盘上的文件不会被触及。检查序列号是否与您要使用的磁盘匹配。
plan-erases-replace = { $serial } 上的所有内容都被删除。它所替换的磁盘不会被写入。
plan-erases-disk = 擦除会删除 { $disk } 上的分区表和文件系统签名，以便可以重新使用磁盘。其文件无法再打开，并且此操作无法撤销；数据本身可能仍然可以恢复。检查 { $disk } 是否是您要擦除的磁盘。
plan-from-parity = 奇偶校验最后更新为 { $when }。此后对 { $serial } 上的文件所做的更改都会丢失。
plan-replaces = 取代
plan-replacement = 新盘
plan-old-missing = 缺失
plan-old-missing-disk = 磁盘丢失
plan-from-parity-never = 奇偶校验尚未更新，因此无法全部重建文件。
plan-from-parity-failed = 上次奇偶校验更新失败，因此最近的更改也可能会丢失。
plan-replace-encrypted = 新磁盘也已加密。阵列仍可使用相同的 Unraid 密码解锁。
plan-name = 名称
plan-layout = 布局
plan-layout-value = { $layout } ({ $kind })
plan-step-zfs-import = 以只读方式导入池
plan-step-zfs-mount = 以只读方式打开其文件系统；加密的保持锁定
plan-step-share-folders = 以只读方式共享每个顶级文件夹
plan-step-unraid-mount = 以只读方式打开每个数据盘
plan-step-unraid-merge = 将磁盘上的每个文件夹合并到一个视图中
plan-step-lvm-activate = 打开卷组并将每个卷设为只读
plan-step-lvm-mount = 以只读方式打开每个卷的文件系统；通过只读循环设备的 VM 磁盘
plan-step-parity-untouched = 保持奇偶校验磁盘不变
plan-step-unshare = 停止共享其文件夹
plan-step-unmount = 关闭磁盘；它们没有任何改变
plan-step-array-mount = 每次启动时以读写方式打开每个数据盘
plan-step-array-merge = 将磁盘合并为一个池；新文件将转到可用空间最多的磁盘
plan-step-array-shares = 共享每个顶级文件夹
plan-step-parity-erase = 擦除旧的奇偶校验磁盘
plan-step-parity-format = 将其格式化为 SnapRAID 奇偶校验
plan-step-parity-config = 用它保护每一个数据盘
plan-step-parity-sync = 现在计算奇偶校验，然后每晚计算一次
plan-step-replace-zfs = 添加新磁盘代替旧磁盘
plan-step-replace-resilver = 将数据从其他磁盘复制到该磁盘上。在此完成之前，池没有第二个副本，因此请保持其他磁盘连接
plan-step-replace-btrfs = 将数据从另一磁盘复制到新磁盘上
plan-step-replace-balance = 确保所有内容都再次镜像
plan-step-replace-format = 格式化新磁盘代替旧磁盘
plan-step-replace-rebuild = 根据奇偶校验重建其文件
plan-step-replace-check = 检查重建文件的奇偶校验
plan-step-replace-sync = 更新奇偶校验
plan-adopts = 写入这些磁盘会使 Unraid 的奇偶校验过时。在您在此处进行设置之前，该阵列没有奇偶校验。磁盘稍后可以返回到 Unraid，但 Unraid 必须重建其奇偶校验。
plan-writes-nothing = 没有任何内容写入这些磁盘。您可以随时将它们返回到原来的系统。
plan-keeps-files = 文件保留在原处；只有份额会消失。
plan-capacity = 可用空间
plan-path = 位置
plan-disks = { $count ->
    [one]1盘
   *[other]{ $count } 磁盘
}
plan-untouched = { $count ->
    [one]保持原状
   *[other]保持不变 ({ $count })
}
plan-commands = 命令

## Disks

disks-page-title = 磁盘
disks-page-description = 服务器中的每个磁盘及其上的内容。仅当您擦除包含旧数据的磁盘时，才会对其进行写入。
disks-unused-title = 准备好去泳池了
disks-unused-description = 清空磁盘，准备好创建新池。
disks-in-use-title = 使用中
disks-foreign-title = 未使用，旧数据
disks-foreign-description = 导入池或磁盘以只读方式打开其文件，或擦除磁盘以在池中使用它。除非您将其删除，否则此处不会写入任何内容。
disk-identity-shared = 它的标识不是唯一的（第二个命名空间或路径），因此它不能被删除或在池中使用
disk-line = { $device } · { $size } · { $transport }
disk-unnamed = 未命名磁盘
disk-erase = 擦除磁盘…
disk-erase-why = 擦除该磁盘
disk-erase-hint = 它仍然保留旧数据。擦除会删除分区表和文件系统签名，以便可以重新使用磁盘。
disk-erase-title = 删除{ $disk }？
disk-erase-confirm = 擦除磁盘
disk-erase-done = { $disk } 被删除
role-empty = 未使用
role-system = 系统
role-pool = 池 { $pool }
role-zfs = ZFS 池 { $pool }
role-unraid-data = 恢复数据·{ $filesystem }
role-unraid-data-encrypted = Unraid数据·加密{ $filesystem }
role-unraid-data-locked = 解密数据·加密
role-unraid-parity = 未突袭奇偶校验
role-unraid-flash = 取消突袭闪光
role-proxmox = Proxmox LVM
role-plain = { $filesystem }
role-plain-labelled = { $filesystem } “{ $label }”
role-unknown = 未知
role-in-use = 使用中
role-note-zfs-host = 最后由 { $host } 使用

## Pools

pools-title = 泳池
pools-description = 经典池使用一种布局组合磁盘。单独备份您的文件。
pools-new = 新泳池
pools-none = 还没有泳池
pools-none-hint = { $count ->
    [one]1 个未使用的磁盘已准备好用于池。
   *[other]{ $count } 未使用的磁盘已准备好用于池。
}
pools-none-no-disks = 添加一个空磁盘，或在“磁盘”下擦除包含旧数据的磁盘，以创建池。
pool-summary = { $kind } · { $layout } ·{ $disks ->
    [one]1盘
   *[other]{ $disks } 磁盘
}
pool-usage = 使用了 { $size } 的 { $used }
pool-name = 名称
pool-filesystem = 文件系统
pool-layout = 布局
pool-disks = { $count ->
    [one]磁盘
   *[other]磁盘（至少 { $count }）
}
pool-create-confirm = { $count ->
    [one]擦除 1 个磁盘并创建
   *[other]擦除 { $count } 磁盘并创建
}
pool-created = 池 { $name } 已创建
pool-review-title = { $count ->
    [one]擦除 1 个磁盘并创建“{ $name }”？
   *[other]擦除 { $count } 磁盘并创建“{ $name }”？
}
kind-zfs = ZFS
kind-btrfs = btrfs
kind-array = 采用阵列
layout-independent = 无奇偶校验
layout-snapraid = SnapRAID 奇偶校验
array-no-parity = 无奇偶校验
array-no-parity-hint = 如果磁盘发生故障，其上的文件就会丢失。不使用旧的奇偶校验磁盘。
array-unprotected = 无保护
array-parity-setup = 设置奇偶校验…
array-parity-snapraid = 受 SnapRAID 奇偶校验保护
array-parity-synced = 奇偶校验上次更新 { $when }
array-parity-not-synced = 奇偶校验尚未计算
array-parity-title = 为 { $name } 设置奇偶校验
array-parity-intro = SnapRAID 将奇偶校验保留在旧奇偶校验磁盘上并每晚更新。如果其中一个磁盘出现故障，它可以将文件重建为上次更新时的状态；此后的更改不受保护。该磁盘上的 Unraid 奇偶校验被删除。
array-parity-review = 擦除奇偶校验磁盘并设置 SnapRAID？
array-parity-confirm = 擦除并设置奇偶校验
array-parity-done = { $name } 受 SnapRAID 奇偶校验保护
pool-locked = 加密磁盘已锁定
pool-locked-hint = 每次重新启动时磁盘都会锁定。在您解锁之前，{ $name } 上的文件、共享和计划检查不可用。
pool-unlock = 开锁…
pool-unlock-title = 解锁 { $name }
pool-unlock-body = 输入用于在 Unraid 中启动阵列的密码。它没有被存储。
pool-unlock-confirm = 解锁
pool-disk-missing-title = 缺少磁盘·{ $serial }
pool-disk-missing = 缺失：未连接或未检测到。
pool-disk-risk = { $name } 在被替换之前没有第二个副本。
pool-disk-risk-array = { $name } 的文件在被替换之前不可用；它的文件是根据奇偶校验重建的。
pool-size-locked = 解锁后显示尺寸
pool-checks = 支票
import-adopt-incomplete-title = 并非所有阵列的磁盘都在这里
pool-replace = 代替…
pool-replace-title = 更换 { $name } 中的磁盘
pool-replace-intro = { $old } 将被替换。池将其数据从其他磁盘复制到新磁盘上。
pool-replace-intro-array = { $old } 将被替换。其文件通过奇偶校验重建到新磁盘上。
pool-replace-with = 替换为
pool-replace-no-disk = 连接一个至少与其替换的磁盘一样大的空磁盘。
pool-replace-review = 擦除新磁盘并更换？
pool-replace-confirm = 擦除并替换
pool-replaced = { $name } 中的磁盘被替换
pool-degraded-unprotected = 缺少一个磁盘
pool-degraded-unprotected-hint = 该池不保留副本或奇偶校验，因此无法重建磁盘。重新连接以访问其文件。
check-scrub = 擦洗
check-sync = 奇偶校验更新
check-schedule = { $check } 时间表
check-schedule-daily = 日常的
check-schedule-weekly = 每周
check-schedule-monthly = 每月
check-schedule-off = 关闭
check-schedule-saved = 日程已保存
check-now = 立即查看
check-started = 开始了。它一直在后台运行。
check-running = 跑步…
check-never = 尚未运行
check-next = 下一个 { $when }
check-due-now = 现在到期
check-due-days = in { $days ->
    [one]1天
   *[other]{ $days } 天
}
check-last-ok = 上次运行 { $when }：没有问题
check-last-repaired = 上次运行{ $when }：损坏的数据已修复
check-last-failed = 上次运行 { $when }：失败
check-failed = 失败
check-repaired = 已修复
layout-single = 单盘
layout-mirror = 镜子
layout-raidz1 = RAIDZ1
layout-raidz2 = RAIDZ2
layout-single-hint = 无冗余：如果磁盘出现故障，其文件就会丢失。
layout-mirror-hint = 每个磁盘都保存有完整的副本。除了一个磁盘出现故障外，其他所有磁盘都不会出现故障。
layout-raidz1-hint = 一张磁盘的奇偶校验价值。一个磁盘出现故障后仍能幸存。
layout-raidz2-hint = 两个磁盘的奇偶校验。两个磁盘发生故障后仍能幸存。
health-pool-online = 健康
health-pool-degraded = 降级
health-pool-faulted = 有缺陷
health-pool-unavailable = 不可用
health-pool-locked = 锁定
dataset-new = 新数据集
dataset-new-in = { $pool } 中的新数据集
dataset-name = 名称
dataset-hint = 数据集是一个具有自己的快照的文件夹，例如媒体或照片。
dataset-create-confirm = 创建
dataset-created = 已创建数据集 { $name }

## Shares

shares-title = 股份
shares-description = 人们从电脑上打开的文件夹位于 \\{ $server }。人们使用他们的服务器账户登录，除非共享对任何人开放。标记为 NFS 的共享也可以从您列出的电脑上打开。
shares-new = 新分享
shares-none = 尚未分享任何内容
shares-none-hint = 共享数据集，以便人们可以从电脑上打开它。
shares-none-no-datasets = 首先创建一个池和一个数据集。
share-name = 名称
share-name-hint = 人们在网络上看到的名字。
share-dataset = 数据集
share-access = 谁能打开
share-access-for = 访问 { $user }
access-none = 无法访问
access-read = 读取
access-write = 读写
share-nobody = 还没人
share-anyone = 网络上的任何人
share-anyone-badge = 任何人
share-anyone-summary-read = 任何人都可以查看
share-anyone-summary-write = 任何人都可以编辑
share-anyone-warning-read = 您网络上的任何人都可以打开和复制这些文件，无需密码。一些 Windows PC 拒绝无密码共享；共享密码仍然有效。
share-anyone-warning-write = 您网络上的任何人都可以更改或删除这些文件，无需密码，包括访问者的电话。快照可让您取回文件。
plan-guest-read = 您网络上的任何人都无需密码即可阅读此共享。
plan-guest-write = 您网络上的任何人都可以更改和删除此共享中的文件，无需密码。
share-access-summary-read = { $user }可以查看
share-access-summary-write = { $user } 可以编辑
share-read-only = 只读
share-edit = 分享 { $name }
share-save = 保存
share-saved = 分享 { $name } 已保存
share-remove = 停止分享
share-remove-title = 停止共享 { $name }？
share-removed = { $name } 不再共享
share-tm = 用于时间机器备份
share-tm-badge = 时间机器
share-tm-no-writer = 至少让一个人读写，以便他们可以备份。
share-tm-hint = 您网络上的 Mac 可以在 Time Machine 设置中找到此共享。可以编辑此共享的人员可以对其进行备份，并且可以看到彼此的备份，因此请在每台 Mac 上打开加密备份。
share-tm-limit = 所有备份的空间 (GB)
share-tm-limit-hint = 留空以使用整个共享。当时间机器已满时，它会删除旧的备份。
share-tm-limit-invalid = 使用至少 10 的整数，或留空
share-nfs = 还分享了 NFS
share-nfs-badge = NFS
share-nfs-summary = NFS：{ $clients }
share-nfs-clients = 可以安装它的电脑
share-nfs-clients-hint = 一个或多个地址，以空格分隔。 192.168.1.0/24 表示从 192.168.1.1 到 192.168.1.254 的所有设备。
share-nfs-clients-invalid = 使用地址或网络，例如 192.168.1.20 或 192.168.1.0/24。不允许与互联网上的每个地址共享。
share-nfs-read-only = 只读超过 NFS
share-nfs-warning = NFS 没有密码，并且忽略上面列出的人员。这些地址上的每个设备（包括 Wi-Fi 上的访客）都可以打开共享并更改其文件，除非打开了 NFS 上的只读。通过 NFS 写入的文件属于共享组，而不属于某个人。
share-nfs-mount = 在 Linux 电脑上，使用以下命令安装它：
## Snapshots

snapshots-title = 快照
snapshots-description = 快照保留数据集的早期版本，因此可以恢复已删除或更改的文件。
snapshots-dataset = 数据集
snapshots-no-datasets = 创建一个数据集来拍摄它的快照。
snapshots-schedule = 日程
snapshots-schedule-hint = 根据服务器本地时间和日期自动获取；当数量多于您保留的数量时，最旧的将被删除。
snapshots-schedule-for = { $dataset } 的快照
snapshots-change = 改变
snapshots-off = 没有自动快照
snapshots-keep-hint = 各保留多少个。 0 关闭该类型并删除其自动快照。
snapshots-save = 保存
snapshots-saved = 日程已保存
snapshots-list = { $count ->
    [one]1 快照
   *[other]{ $count } 快照
}
snapshots-none = 还没有快照
snapshots-latest = 显示最新的 { $count }
snapshots-unavailable = 快照不可用
keep-hourly = { $count } 每小时
keep-daily = { $count } 每天
keep-weekly = { $count } 每周
keep-monthly = { $count } 每月
kind-label-hourly = 每小时
kind-label-daily = 日常的
kind-label-weekly = 每周
kind-label-monthly = 每月
snapshot-manual = 手动的
snapshot-take = 拍摄快照
snapshot-take-confirm = 拍摄快照
snapshot-name = 名称
snapshot-name-hint = 例如清理前。手动快照永远不会自动删除。
snapshot-taken = 拍摄的快照 { $name }

## Import

import-title = 导入磁盘
import-description = 来自 Unraid、TrueNAS 或 Proxmox 的磁盘。只读导入不会更改这些磁盘，因此您可以随时将它们放回旧系统中。也可以采用 Unraid 阵列，以便在此处写入。
import-none = 没有什么可导入的
import-none-hint = 连接另一个系统的磁盘，它们就会出现在这里。
import-unraid-found = Unraid 阵列 { $name }
import-lvm-found = Proxmox 存储 { $name } (LVM)
import-zfs-found = ZFS 池 { $name }
import-counts = { $data ->
    [one]1个数据盘
   *[other]{ $data } 数据盘
}{ $missing ->
    [0] {""}
   *[other]{" ("}{ $missing } 缺失 {")"}
}{ $untouched ->
    [0] {""}
    [one]{ " · 1 个奇偶校验磁盘" }
   *[other]{" · "}{ $untouched } 奇偶校验磁盘
}{ $gone ->
    [0] {""}
    [one]{"·1 个奇偶校验磁盘（未连接）"}
   *[other]{" · "}{ $gone } 奇偶校验磁盘（未连接）
}
import-untouched = 保持原状
import-read-only = 只读
import-shared-as = 共享只读为 { $shares }
import-show = 导入只读
import-show-title = 导入 { $name } 只读？
import-shown = { $name } 导入为只读
import-release = 停止导入
import-release-title = 停止导入 { $name }？
import-released = { $name } 不再导入
import-note-last-used-by = 最后由 { $value } 使用
import-note-parity-untouched = 只读导入不会影响奇偶校验磁盘，因此阵列对于 Unraid 保持有效。
import-note-flash-shares = 闪存驱动器列出了共享 { $value }。
import-note-incomplete = 并非所有池磁盘都已连接。
import-note-pool-state = ZFS 将池报告为 { $value }。
import-note-unsupported-features = 该池使用该服务器尚不支持的 ZFS 功能。
import-note-name-taken = 该服务器已有一个名为 { $value } 的池。
import-note-zfs-status = { $value }
import-note-lvm-volumes = 每个卷都成为自己的只读共享：根目录是 Proxmox 系统本身，每个虚拟机或容器磁盘都有一个。 vm-101中的数字是Proxmox中VM的ID； part2 是它的第二个分区。
import-note-system-pool = 这是TrueNAS自己的系统盘，不是你的文件。您的文件位于其他池中，因此您通常不需要导入此文件。
import-note-missing-disks = 数组中缺失：{ $value }
import-adopt = 以读写方式采用…
import-adopt-title = 以读写方式采用 { $name }
import-adopt-intro = 与只读导入不同，此服务器写入阵列：其数据磁盘成为一个池，每个顶级文件夹成为一个共享。文件保留在原处。设置奇偶校验之前不会提供奇偶校验。
import-adopt-unwell = { $disks }{ $count ->
    [one]正在报告错误。
   *[other]正在报告错误。
}如果没有奇偶校验，发生故障的磁盘就会丢失其上的文件。首先将它们复制到其他地方，或者在采用后立即设置奇偶校验。
import-adopt-review = 将该阵列采用为 { $name }？
import-adopt-confirm = 采用
import-adopted = 该阵列现在是存储池 { $name }
import-missing = 丢失的
import-not-connected = 未连接
import-dataset-locked = 加密·锁定。在您解锁之前，不会显示其文件。
import-dataset-locked-children = 加密·锁定。它的文件和{ $children ->
    [one]里面的数据集
   *[other]里面的 { $children } 数据集
}在您解锁之前不会显示。
import-dataset-unlock = 开锁…
import-dataset-unlock-title = 解锁 { $name }
import-dataset-unlock-passphrase = 输入您为此数据集设置的密码。其文件成为只读共享；磁盘上没有任何变化。该密码不会被存储，因此您需要在服务器重新启动后再次输入该密码。
import-dataset-unlock-key = 该数据集使用生成的密钥。选择您从 TrueNAS 导出的密钥文件（数据集 › 导出密钥），或粘贴密钥（64 个字符，0–9 和 a–f）。其文件成为只读共享；磁盘上没有任何变化。该密钥不会被存储，因此您需要在服务器重新启动后再次输入该密钥。
unlock-key = 钥匙
unlock-key-file = 选择密钥文件…
unlock-key-file-wrong = 该文件没有 { $name } 的键。
unlock-key-file-unreadable = 该文件不是 TrueNAS 密钥文件。
unlock-key-file-chosen = 来自 { $name }
unlock-key-hint = 64 个字符，0–9 和 a–f
unlock-dataset-passphrase-hint = 区分大小写，至少 8 个字符
import-system-badge = TrueNAS系统
import-missing-parity = 奇偶校验磁盘未连接。导入或采用不需要它。
import-unusable = 无法使用
import-missing-missing = 在阵列配置中命名但未连接。
import-missing-zfs = 保存 ZFS，已采用的阵列无法使用该 ZFS。
import-missing-reiserfs = 包含此服务器无法读取的 ReiserFS。
import-missing-unrecognised = 无法识别其内容{ $detail ->
    [none] .
   *[other]：{ $detail }。
}
import-adopt-incomplete = 阵列中的每个磁盘的配置名称都需要采用它。连接丢失的磁盘，或以只读方式导入以查看其他磁盘上的文件。
import-encrypted = 加密磁盘
import-encrypted-hint = 锁定。系统会要求您提供 Unraid 密码。
import-unlocked-read-only = 解锁只读
import-unlocked-read-write = 解锁供采用
import-lock = 锁定
import-locked = 磁盘再次被锁定
import-unlock = 解锁
import-unlock-title = 解锁 { $name }
import-unlock-import = 输入用于在 Unraid 中启动阵列的密码。磁盘以只读方式打开；它们没有任何变化。不存储密码。尚不支持密钥文件。
import-unlock-adopt = 输入用于在 Unraid 中启动阵列的密码。磁盘以读写方式打开以供采用。该密码不会被存储，因此每次重新启动后您都需要再次输入该密码。尚不支持密钥文件。
unlock-passphrase = 密码短语
unlock-passphrase-hint = 区分大小写，与您在 Unraid 中输入的完全相同
plan-missing-disks = { $count ->
    [one]{ $disks } 丢失或不可用，因此其文件不会出现。
   *[other]{ $disks } 丢失或不可用，因此它们的文件不会出现。
}

## Users

users-title = 用户
users-description = 您的账户以及可以使用此服务器的每个人。
users-everyone = 每个人
users-add = 新用户
user-name = 名称
user-role = 角色
user-password = 密码
user-password-hint = 至少 12 个字符
user-password-title = 为 { $name } 设置密码
user-password-save = 设置密码
user-password-set = { $name } 设置的密码
user-remove = 移除
user-remove-title = 删除 { $name }？
user-remove-body = 他们无法再登录或打开共享。他们的文件保留下来。
user-added = 添加了 { $name }
user-removed = { $name } 已删除
user-you = 你
role-admin = 管理员
role-member = 成员
snapshot-auto-hourly = 每小时快照
snapshot-auto-daily = 每日快照
snapshot-auto-weekly = 每周快照
snapshot-auto-monthly = 每月快照

## Account and share passwords

nav-account = 账户
account-title = 账户
account-description = 您的登录、两步登录和共享密码。
account-shares-title = 股份
account-yours = 您的账户
account-signed-in = 现已登录
account-password-hint = 用于登录此仪表板
account-password-title = 更改您的登录密码
account-password-current = 当前密码
account-password-new = 新密码
account-password-sessions = 您在此保持登录状态。在您注销时登录的所有其他浏览器和设备。
account-password-changed = 登录密码已更改
account-totp = 两步登录
account-totp-hint = 登录还需要您手机上的身份验证器应用程序提供代码
account-totp-on-badge = 开启
account-totp-off-badge = 关闭
account-totp-short = 两步登录
account-totp-turn-on = 打开
account-totp-turn-off = 关
account-totp-on-title = 开启两步登录
account-totp-scan = 使用身份验证器应用程序扫描此代码，然后输入其显示的六位数代码。
account-totp-qr = QR code 用于您的验证器应用程序
account-totp-manual = 或者在应用程序中输入此键：
account-totp-codes-title = 保存您的恢复代码
account-totp-codes-body = 如果您丢失了手机，每个代码都会让您登录一次。将它们放在安全的地方：它们现在才显示。
account-totp-codes-saved = 我救了他们
account-totp-off-title = 关闭两步登录？
account-totp-off-body = 输入验证器应用程序中的代码。然后登录仅要求您输入密码。
account-totp-off-done = 两步登录已关闭
share-password = 共享密码
share-password-why = 共享使用单独的密码，因为文件共享存储它的安全性不如登录密码。
share-password-none = 未设置 · 无法打开股票
share-password-none-short = 没有共享密码
share-password-set = 设置·打开他们有权访问的共享
share-password-set-self = 设置·为您可以打开的股票
share-password-generate = 产生
share-password-choose = 选择…
share-password-choose-title = 选择共享密码
share-password-save = 保存
share-password-turn-off = 关
share-password-generated-title = 新的共享密码
share-password-generated-body = 当您的电脑要求登录共享时，请使用此密码和名称 { $name }。现在才显示。
share-password-copy = 复制
share-password-copied = 已复制
share-password-copy-failed = 这里不支持复印；请选择密码。
share-password-done = 完成
share-password-saved = 分享密码已保存
share-password-removed = 共享访问已关闭
share-password-failed = 共享密码未更改

## Settings and time zone

nav-settings = 设置
settings-title = 设置
settings-description = 整个服务器的设置。
settings-unavailable = 设置不可用
settings-time-zone = 时区
settings-time-zone-hint = 每日、每周和每月快照遵循该区域的日期，包括夏令时变化。
settings-time-zone-saved = 时区设置为 { $zone }
settings-time-zone-failed = 时区未更改
setup-time-zone = 时区
setup-time-zone-hint = 快照时间表遵循该区域的日期。您可以稍后在“设置”中更改它。

## Apps

nav-apps = 应用程序
apps-title = 应用程序
apps-description = 针对 enzimOS 服务器审核并随其安装的应用程序。每个都独立运行，仅在安装之前显示其存储和访问权限。
apps-store = 应用商店
apps-installed = { $count ->
    [0]已安装
   *[other]已安装 ({ $count })
}
apps-search = 搜索应用程序
apps-no-match = 没有应用匹配
apps-catalogue-problem = 目录无法刷新；显示最后一张
apps-need-pool = 首先创建一个池
apps-need-pool-hint = 每个应用程序将其数据保存在池中自己的数据集中，因此可以在更新之前对其进行快照。
apps-badge-installed = 已安装
apps-badge-ai = 使用 AI
apps-badge-gpu-required = 需要 GPU
apps-none-installed = 还没有应用程序
apps-none-installed-hint = 从商店安装一个。
apps-update-available = { $version } 可用
apps-status-running = 正在运行
apps-status-starting = 开始
apps-status-unhealthy = 没有回应
apps-status-stopped = 已停止
apps-open = 打开
apps-version-licence = 版本 { $version } · { $licence }
apps-it-may = 它能做什么
apps-homepage = 项目网站
apps-manual-migrations = 此应用程序的更新可能会更改其数据库，因此它们永远不会自动安装。首先对其数据进行快照。
apps-install = 安装
apps-install-title = 安装 { $name }
apps-install-review = 安装{ $name }？
apps-installed-toast = { $name } 已安装
apps-pool = 数据池
apps-pool-hint = 应用程序自己的数据集在此处创建并在每次更新之前进行快照。
apps-share-rw = 该应用程序可以读取和更改此共享中的文件。
apps-share-ro = 该应用程序只能读取此共享。
apps-share-read-only = { $name }（只读）
apps-share-missing = 首先为“{ $label }”创建一个共享。
apps-restore-queued = 恢复设置后重新安装
apps-restore-failed = { $reason }
apps-restore-why-download = 无法下载或启动
apps-restore-why-pool = 它的数据不在恢复的池中
apps-restore-why-policy = 已不符合商店规定
apps-restore-why-gone = 商店里已经没有了
apps-restore-why-port = 它的网络端口被占用
apps-restore-why-gpu = 它需要一个该服务器没有的 GPU
apps-restore-why-other = 出了点问题
apps-restore-kept = 恢复并未删除您的应用数据。
apps-restore-kept-pool = 连接并导入保存此应用程序数据的池，然后重试。
apps-restore-section = 从您的设置备份
apps-restore-retry-ask = 再试一次…
apps-restore-failed-title = { $name } 无法再次安装
apps-restore-failed-because = { $reason }.
apps-restore-details = 详情
apps-restore-retry = 再试一次
apps-restore-retry-title = 再次安装{ $name }？
apps-restore-retry-done = { $name } 再次安装
apps-badge-restoring = 安装中
apps-badge-restore-failed = 无法安装
apps-gpu = 使用 GPU
apps-gpu-hint = 更快的视频和照片处理。
apps-gpu-none = 此服务器没有应用程序可以使用的 GPU。
apps-coral = 使用珊瑚色 TPU
apps-coral-hint = 通过附加的 Coral USB 或 PCIe TPU 进行硬件对象检测。
apps-coral-none = 此服务器未连接 Coral TPU。
apps-macvlan-address = 可选的专用 LAN IP (enzimos-lan macvlan)
apps-macvlan-hint = 对于隔离桥接模式留空。输入保留的 IPv4 地址会直接在 LAN 上公开所有容器侦听器，而无需主机网络。
apps-manage-meta = 版本 { $version } · { $dataset } 中的数据
apps-update = 更新
apps-update-to = 更新至 { $version }
apps-update-expands = 新版本还将被允许：
apps-update-snapshot = 首先对其数据进行快照；如果新版本没有启动，旧版本将带着其数据返回。
apps-update-title = 更新{ $name }？
apps-updated = { $name } 已更新
apps-start = 开始
apps-stop = 停止
apps-restart = 重新启动
apps-start-title = 启动{ $name }？
apps-stop-title = 停止{ $name }？
apps-restart-title = 重新启动{ $name }？
apps-start-done = { $name } 开始
apps-stop-done = { $name } 已停止
apps-restart-done = { $name } 已重新启动
apps-categories = 类别
apps-category-all = 全部
apps-category-ai = AI
apps-category-backup = 备份
apps-category-development = 发展
apps-category-documents = 文档
apps-category-files = 文件
apps-category-home = 智能家居
apps-category-media = 媒体
apps-category-monitoring = 监控
apps-category-music = 音乐
apps-category-network = 网络
apps-category-passwords = 密码
apps-category-photos = 照片
apps-category-productivity = 效率
apps-category-security = 安全
apps-screenshots = 截图
apps-screenshot-n = { $name } 屏幕截图 { $n }
apps-screenshot-previous = 上一步
apps-screenshot-next = 下一步
apps-settings = 设置
apps-settings-title = { $name } 设置
apps-settings-hint = 选择它使用的共享。它自己的数据保留在 { $dataset } 中。
apps-settings-none = 此应用程序没有可更改的设置。
apps-settings-confirm = 保存并重新启动
apps-settings-done = { $name } 使用新设置重新启动
step-app-configure = 保存其设置…
plan-step-app-configure = 保存新设置
plan-app-changes = 变化
plan-app-share-change = { $label }: { $from } → { $to }
plan-app-gpu-on = 使用 GPU
plan-app-gpu-off = 停止使用 GPU
apps-logs = 日志
apps-version = 版本 { $version }
apps-licence = 许可证：{ $licence }
apps-manage = 管理
capability-net-bind-service = 使用标准网络端口
capability-net-admin = 更改网络设置
capability-net-raw = 发送原始网络流量
capability-net-broadcast = 在网络上发送广播
capability-sys-admin = 管理系统
capability-chown = 更改文件的所有者
capability-dac-override = 打开它可以到达的任何文件
capability-fowner = 更改任何文件的权限
capability-setuid = 切换到另一个用户
capability-setgid = 切换到另一个组
capability-sys-nice = 以更高优先级运行
capability-kill = 停止其他进程
apps-logs-title = { $name } 日志
apps-logs-empty = 尚未记录任何内容。
apps-remove = 移除
apps-remove-title = 删除 { $name }？
apps-removed = { $name } 已删除
apps-keep-data = 保留其数据
apps-keep-data-hint = { $dataset } 保留，因此重新安装可以使用它。
permission-storage-share-ro = 阅读您为“{ $label }”选择的共享
permission-storage-share-rw = 阅读并更改您为“{ $label }”选择的共享
permission-storage-data-rw = 将“{ $label }”保留在自己的数据集中
permission-storage-data-ro = 阅读“{ $label }”
permission-gpu-optional = 如果允许，请使用 GPU
permission-gpu-required = 使用 GPU
permission-coral-optional = 如果允许，请使用附加的 Coral USB/PCIe TPU
permission-coral-required = 使用附加的 Coral USB/PCIe TPU
permission-host-network = 直接使用服务器的网络，查找设备
permission-macvlan = enzimos-lan (macvlan) 上可选的专用 LAN 地址，用于本地设备发现，无需主机网络
permission-lan-ports = 被家庭网络上的设备找到（端口 { $ports }）
permission-capabilities = 使用这些系统权限：{ $capabilities }
permission-ai = 使用服务器的 AI
plan-app-version = 版本
plan-app-web = 网址
plan-app-share-ro = 将共享 { $share } 读取为“{ $label }”
plan-app-share-rw = 读取共享 { $share } 并将其更改为“{ $label }”
plan-app-data = 将“{ $label }”保留在其自己的数据集中，{ $dataset }
plan-app-images = { $count ->
    [one]图像
   *[other]图片 ({ $count })
}
plan-app-host-network = 它直接使用服务器的网络。审核原因：{ $reason }
plan-app-expansions = 新版本还将被允许：
plan-app-migrations = 此更新可能会更改应用程序的数据库。首先对其数据进行快照。
plan-app-delete-data = { $dataset } 中的数据及其快照将被删除。
plan-app-keep-data = 其数据保留在 { $dataset } 中。
plan-step-app-dataset = 创建其数据集
plan-step-app-pull = 下载它
plan-step-app-start = 开始吧
plan-step-app-health = 检查它是否启动
plan-step-app-snapshot = 快照其数据
plan-step-app-rollback-on-failure = 如果没有回答，则返回到当前版本及其数据
plan-step-app-stop = 停下来
plan-step-app-keep-data = 保留其数据
plan-step-app-delete-data = 删除其数据
step-checking = 检查…
step-app-dataset = 创建其数据集…
step-app-pull = 正在下载…
step-app-start = 开始…
step-app-health = 等待它的答复……
step-app-snapshot = 对其数据进行快照…
step-app-rollback = 它没有回答；回去…
step-app-stop = 停止…
step-app-delete-data = 正在删除其数据…
share-password-none-self = 未设置 · 您无法打开股票
share-password-change = 改变…
share-password-change-title = 更改共享密码
share-password-change-body = 保存当前共享密码的电脑将需要新密码。
share-password-off-title = 关闭 { $name } 的共享访问吗？
share-password-off-body = 使用当前共享密码的电脑无法再打开共享。
user-sign-in-password = 登录密码
user-sign-in-password-hint = 对于仪表板。结束该账户的每个会话。
user-change = 改变…
apps-badge-update = 有可用更新
apps-update-allow = 允许并更新
apps-create-pool = 创建一个池
plan-app-allowed = 它将被允许
expansion-storage = 使用新存储“{ $key }”
expansion-storage-access = 使用“{ $key }”更改它的功能

## Devices and pairing
nav-devices = 设备
devices-title = 设备
devices-description = 与 { $server } 配对的电脑。从电脑的“设置”>“服务器”页面配对电脑。
devices-unavailable = 设备不可用
devices-list-title = 配对设备
devices-none = 没有配对的电脑
devices-none-hint = 在 enzimOS 电脑上，打开设置 › 服务器并选择 { $server }。
devices-backups-title = 备份
devices-backups-kept = 备份保存在 { $dataset } 中
devices-backups-kept-hint = 每台电脑的备份都在电脑上加密。服务器将它们的每日快照保留两周。
devices-backups-none = 配对的电脑尚无法备份
devices-backups-none-hint = 选择一个池来保存加密备份。
devices-backups-no-pool = 首先创建一个池；备份保存在一台上。
devices-backups-set-up = 选择泳池…
devices-backups-set-up-title = 在池中保留备份
devices-backups-set-up-body = 配对电脑备份到该池上的新数据集。它们的备份在每台电脑上都经过加密，因此服务器无法读取它们。
devices-backups-pool = 存储池
devices-backups-set-up-confirm = 设置备份
devices-backups-ready = 配对的电脑现在可以备份
device-feature-backups = 备份
device-feature-ai = AI
device-feature-files = 文件
device-feature-notifications = 通知
device-seen = 见过 { $when }
device-paired = 配对 { $when }
device-backups = 备份使用 { $used }
device-backups-of = 备份使用 { $used } 或 { $quota }
device-ai-today = { $count ->
    [one]今天有 1 个 AI 请求
   *[other]今天 { $count } AI 请求
}
device-cleanup = 允许清理
device-cleanup-until = 可能会删除旧备份，直到 { $time }
device-cleanup-stop = 停止清理
device-cleanup-allowed = { $name } 可能会删除一小时内的旧备份
device-cleanup-failed = 不允许清理
device-quota = 备份空间…
device-quota-title = { $name } 的备份空间
device-quota-label = 大部分空间，在 GB 中
device-quota-hint = 留空，除了池的可用空间外没有任何限制。
device-quota-invalid = 输入千兆字节的整数
device-quota-save = 保存
device-quota-failed = 备份空间没有改变
device-remove = 消除…
device-remove-title = 删除 { $name }？
device-remove-body = 它无法再到达 { $server }。要再次使用服务器，请重新配对。
device-remove-backups = 它的备份保留在服务器上，{ $account } 的另一台电脑可以从中恢复。
device-remove-files = { $account } 的共享密码发生更改，并且 { $account } 的其他配对电脑收到新密码。
device-remove-confirm = 移除
device-removed = { $name } 已删除
device-remove-failed = 电脑没有被删除
pairing-code-title = 配对 { $device }
pairing-code-body = { $account } 与 { $device } 配对。在 { $device } 上键入此代码。
pairing-code-label = 配对码
pairing-code-expires = 于 { $time } 到期
pairing-code-hint = 如果您没有启动此操作，请不要共享代码并取消配对。该代码仅适用于一次尝试。
pairing-code-hint-console = 如果您没有开始此操作，请不要共享代码。该代码仅适用于一次尝试。
pairing-code-cancel = 取消配对
pairing-cancel-failed = 配对未取消

## Settings: apps and AI
settings-apps-title = 应用程序
settings-plain-ports = 家庭网络上的纯网址
settings-plain-ports-hint = 应用还会在 http://{ $server }.local 及其自己的端口上应答。关闭此功能以仅使用其安全地址。
settings-plain-ports-open-title = 打开应用程序的纯网址？
settings-plain-ports-close-title = 关闭应用程序的纯网址？
settings-plain-ports-open = 打开并重新启动应用程序
settings-plain-ports-close = 关闭并重新启动应用程序
settings-plain-ports-opened = 应用程序的纯网址已开放
settings-plain-ports-closed = 应用程序仅在其安全地址进行应答
settings-ai-title = AI
settings-ai-ready = 配对的电脑和应用程序可以使用服务器的 AI
settings-ai-running = 正在运行
settings-ai-stopped = 未运行
settings-ai-models = 型号：{ $models }
settings-ai-no-models = 服务器的 AI 没有型号
settings-ai-no-models-hint = 在服务器上添加模型以从配对的电脑和应用程序中使用它。
settings-ai-off = 服务器的 AI 未运行
settings-ai-off-hint = 配对的电脑继续使用自己的 AI。在服务器上安装 AI 服务以共享更大的模型。
boot-title = 启动和磁盘安全
boot-description = 该服务器如何启动和保护其系统磁盘。
boot-on = 开启
boot-off = 关闭
boot-unavailable = 不可用
boot-secure = 安全启动
boot-secure-on = 固件仅启动签名的引导软件，并且系统必须携带该服务器自己的密钥。
boot-secure-off = 在固件中关闭，因此服务器也会启动未签名的软件。
boot-secure-unavailable = 该服务器的固件没有 Secure Boot，或者以旧版 (BIOS) 模式启动。
boot-lockdown = 内核锁定
boot-lockdown-on = 阻止未签名的内核模块和其他更改正在运行的内核的方法，即使对于管理员也是如此。
boot-lockdown-off = 关闭：此服务器是在锁定成为 enzimOS 服务器的一部分之前安装的，或者它启动了不同的系统。
boot-disk = 系统盘加密
boot-encrypted = 加密的
boot-not-encrypted = 未加密
boot-disk-encrypted = 系统和该服务器的密钥已加密。其他磁盘上的存储池不会因此加密。
boot-disk-plain = 重新安装服务器以加密其系统盘。保留其他磁盘上的存储池。
boot-unlock = 开始时解锁
boot-unlock-automatic = 自动
boot-unlock-setting-up = 设置
boot-unlock-recovery = 恢复密钥
boot-unlock-sealed = 当服务器启动其自己的签名系统时（包括更新后），TPM 会解锁磁盘。如果启动设置发生更改，服务器会要求其恢复密钥。
boot-unlock-first-start = 自动解锁。设置在下次启动时完成。
boot-unlock-custom = TPM 通过在仪表板外部进行的设置来解锁磁盘。
boot-unlock-none = 每次启动时在服务器屏幕上输入恢复密钥，或在下面设置自动解锁。
boot-unlock-no-tpm = 该服务器没有 TPM：每次启动时在服务器屏幕上键入恢复密钥。
boot-rebind = 重新设置自动解锁
boot-rebind-hint = 服务器在启动时请求其恢复密钥后，例如在打开 Secure Boot 或固件更新后。
boot-rebind-button = 设置…
boot-rebind-title = 又自动解锁？
boot-rebind-body = 每当服务器按照这次启动的方式启动时，TPM 就会解锁磁盘。输入您在安装时记下的恢复密钥。它没有被存储。
boot-recovery-key = 恢复密钥
boot-rebind-confirm = 设置
boot-rebind-done = 磁盘再次自动解锁
boot-enable-title = 打开 Secure Boot
boot-enable-note = 打开 Secure Boot 会更改服务器的启动方式，因此在启动时它会要求提供恢复密钥。准备好钥匙，然后在此处再次设置自动解锁。
boot-enable-firmware = 连接屏幕和键盘，重新启动服务器并在其固件设置中打开 Secure Boot。如果它无法启动，还允许使用第三方 (Microsoft UEFI CA) 证书。
boot-enable-mok = 下次启动时，当出现蓝色 MOK 管理器时按一个键。选择“从磁盘注册密钥”，选择引导分区，然后选择 ENROLL_THIS_KEY.cer。
boot-enable-fingerprint = 检查指纹是否为：
boot-enable-reboot = 确认，然后选择重新启动。

## System updates
updates-title = 更新
updates-unavailable = 更新不可用
updates-description = 该服务器运行哪个版本以及何时更新。
updates-release = 发布 { $sequence } · { $released }
updates-release-unknown = 发布未知
updates-checking = 正在检查更新…
updates-never-checked = 尚未检查。
updates-check-error = 上次检查失败：{ $error }
updates-available = 版本 { $sequence } 可用。
updates-up-to-date = 最新。检查{ $when }。
updates-check = 立即查看
updates-checking-short = 检查…
updates-check-failed = 无法检查更新
updates-install = 更新…
updates-install-title = 安装版本 { $sequence }
updates-install-confirm = 更新并重启
updates-installed = 更新已安装。服务器重新启动。
updates-restore-point = 恢复点
updates-restore-point-hint = 系统与版本 { $sequence } 一样，保存了 { $when }。您的数据不属于其中。
updates-restore-point-hint-unknown = 系统与上次更新之前一样，保存为 { $when }。您的数据不属于其中。
updates-no-restore-point = 还没有恢复点
updates-no-restore-point-hint = 每次更新都会按原样保存系统，因此您可以返回。只保留最后一个。
updates-roll-back = 回滚…
updates-roll-back-title = 返回恢复点
updates-roll-back-confirm = 回滚并重新启动
updates-rolling-back = 服务器重新启动并返回到恢复点。
updates-automatic = 自动更新
updates-automatic-hint-on = 每天的这个时间安装新版本，然后重新启动。应用程序会停止几分钟。
updates-automatic-hint-off = 离开。仅当您选择时才会安装更新。
updates-automatic-time = 一天中的时间
updates-schedule-failed = 无法更改自动更新
updates-custom = 自定义
updates-custom-source = 更新来自其他来源
updates-custom-source-hint = { $url }，由密钥 { $key } 签名。
updates-default-source = 使用默认源
updates-default-source-title = 再次从 enzim.dev 获取更新
updates-default-source-done = 更新再次来自 enzim.dev。
updates-unsupported = 该服务器无法自行更新
updates-unsupported-hint = 它是在更新存在之前安装的。要获取更新，请重新安装。其他磁盘上的池将保留并可以再次导入。设置、账户和配对电脑将重新设置。
updates-reinstall-needed = 需要重新安装
plan-update-released = 已发布
plan-update-restore-point = 现在的系统保留为恢复点。如果更新后的系统没有启动，服务器会自行返回。
plan-update-restore-point-replaced = 现在的系统将替换当前的恢复点。如果更新后的系统没有启动，服务器会自行返回。
plan-update-restart = 安装更新后服务器将重新启动。
plan-update-restart-apps = 安装更新后服务器将重新启动。 { $apps } 停止并随后重新开始。
plan-update-packages = { $count ->
    [one]1 包变更
   *[other]{ $count } 包发生变化
}
plan-update-new = 新的，{ $version }
plan-rollback-target = 返回至
plan-rollback-to-unknown = 上次更新前的系统
plan-rollback-keeps = 池、共享、快照和应用程序的数据不会更改。
plan-rollback-undoes = 自更新以来对设置、账户和配对电脑所做的更改将被撤销。
plan-rollback-restart = 服务器重新启动以完成。
plan-rollback-restart-apps = 服务器重新启动以完成。 { $apps } 停止并随后重新开始。
step-update-verify = 检查更新是否是正版…
step-update-download = 正在下载更新…
step-apps-stop = 正在停止应用程序…
step-restore-point = 保存恢复点…
step-update-install = 正在安装更新…
step-boot-update = 准备启动新系统…
step-restart = 正在重新启动…

## Linked servers
nav-servers = 服务器
nav-network = 网络
servers-title = 服务器
servers-description = 该服务器和与其链接的 enzimOS 服务器。链接需要两台服务器的管理员。
servers-link = 链接服务器
servers-unavailable = 服务器不可用
servers-this = 这个服务器
servers-linked-by = { $host } · 由 { $account } { $when } 连接
servers-none = 没有链接其他服务器
servers-none-hint = 链接另一个 enzimOS 服务器以在此处和该服务器的服务器页面上查看。
servers-open = 打开
servers-unlink = 取消链接…
servers-unlink-title = 取消链接 { $name }？
servers-unlink-body = { $name } 和 { $server } 停止互相展示。任一服务器上的任何内容都不会被删除，您可以再次链接它们。
servers-unlink-confirm = 取消链接
servers-unlinked = { $name } 未链接
servers-unlink-failed = 无法取消服务器链接
servers-linked = { $name } 已链接
servers-state-good = 良好
servers-state-attention = 需要注意
servers-state-unreachable = 不接听
servers-state-unlinked = 那里未链接
servers-unreachable-hint = 它没有回答。它可能已关闭或位于另一个网络上。
servers-unreachable-since = 最后回答{ $when }。它可能已关闭或位于另一个网络上。
servers-unlinked-hint = 它不再接受该服务器。在此处取消链接，然后根据需要重新链接。
servers-apps = 应用程序
servers-apps-running = { $installed } 的 { $running } 正在运行
servers-computers = 电脑
servers-computers-count = { $count ->
    [one]1 配对
   *[other]{ $count } 配对
}
servers-processor = 处理器
servers-memory = 记忆
servers-of = { $total } 的 { $used }
servers-pool-used = { $name } 中使用的空间
servers-no-pools = 还没有泳池。
servers-version-uptime = 版本 { $version } · 运行于 { $uptime }
servers-link-title = 链接服务器
servers-link-body = 使用另一台服务器的管理员账户登录。然后，该服务器在其仪表板和屏幕上显示一个六位数的代码，您可以在此处输入该代码。
servers-link-looking = 正在该网络上寻找服务器…
servers-link-nearby = 该网络上的服务器
servers-link-address = 服务器
servers-link-address-hint = 它的名称，例如 nas.local，或其地址。
servers-link-account = 该服务器的管理员
servers-link-account-hint = 另一台服务器上的账户，而不是本服务器上的账户。
servers-link-totp = 该账户需要第二个因素。
servers-link-totp-label = 来自验证器应用程序的代码
servers-link-continue = 继续
servers-link-code-title = 输入 { $server } 中的代码
servers-link-code-body = { $server } 现在在其仪表板和自己的屏幕上显示六位数代码。在此输入。
servers-link-code = 代码
servers-link-confirm = 关联
servers-link-unreachable = 另一台服务器没有回答。检查其名称，以及它是否在此网络上。
pairing-link-title = { $device } 想要链接
pairing-link-body = { $account } 正在将服务器 { $device } 链接到此服务器。在 { $device } 上键入此代码。
pairing-link-hint = 如果您没有开始此操作，请不要共享代码，并取消链接。该代码仅适用于一次尝试。
pairing-link-hint-console = 如果您没有开始此操作，请不要共享代码。该代码仅适用于一次尝试。
pairing-link-cancel = 不要链接

## Changing a pool's layout

vdev-mirror = { $count } 磁盘的镜像
vdev-raidz1 = { $count } 磁盘的 RAIDZ1
vdev-raidz2 = { $count } 磁盘的 RAIDZ2
vdev-raidz3 = { $count } 磁盘的 RAIDZ3
vdev-disk = 一张盘
vdev-role-data = 数据·{ $kind }
vdev-role-special = 特殊（元数据和小文件）·{ $kind }
vdev-role-cache = 读缓存 · { $kind }
vdev-role-log = 写入日志·{ $kind }
vdev-role-spare = 备用 · { $kind }
vdev-role-dedup = 重复数据删除表 · { $kind }
pool-activity = 在后台工作
pool-cache-remove = 移除
pool-change = 换池…
pool-change-title = 更改 { $name }
pool-change-advanced = 高级
pool-datasets = 数据集
pool-change-special-disks = 选择 2 或 3 个 SSD
pool-change-cache-disks = 选择 SSD
pool-change-no-ssds = 没有空 SSD。用于元数据的读取缓存和快速 SSD 仅对 SSD 有帮助，因此不提供硬盘。
pool-change-disks = { $count ->
    [one]选择一个磁盘
   *[other]选择 { $count } 磁盘或更多
}
pool-change-no-disks = 没有空磁盘。将磁盘添加到服务器，或在“磁盘”下删除包含旧数据的磁盘。
pool-change-cache = 添加 SSD 读缓存
pool-change-cache-why = 将经常读取的文件的副本保留在快速磁盘上。安全：如果磁盘出现故障，不会丢失任何内容，因此一张磁盘就足够了。
pool-change-cache-title = 将读缓存添加到 { $name }
pool-change-cache-hint = 选择一个快速磁盘，例如 NVMe SSD。它可以加快您经常打开的文件的读取速度；写入速度并不快。
pool-change-cache-confirm = 擦除并添加为缓存
pool-change-cache-done = 读取缓存添加到 { $name }
pool-change-space = 添加磁盘以获得更多空间
pool-change-space-why = 添加一组与池中其余磁盘具有相同保护的磁盘。
pool-change-space-title = 将磁盘添加到 { $name }
pool-change-space-hint = { $count ->
    [one]添加一张磁盘。池将新文件分布到其所有磁盘上。
   *[other]添加 { $count } 磁盘或更多磁盘，保持与池中其他磁盘相同的方式。相同大小的磁盘不会浪费空间。
}
pool-change-space-single-warning = 该池没有副本。添加磁盘会增加空间，但丢失任一磁盘都会丢失整个池。添加镜像磁盘以保留副本。
pool-change-space-confirm = 删除并添加
pool-change-space-done = 添加到 { $name } 的磁盘
pool-change-attach-raidz = 添加 1 个磁盘到 RAIDZ
pool-change-attach-raidz-why = RAIDZ 扩展：池在保持在线状态时会增长大约一个磁盘的空间。之前写入的文件将保留其旧的奇偶校验布局，直到被重写。
pool-change-attach-mirror = 添加镜像盘
pool-change-attach-mirror-why = 将所有内容的完整副本保留在另一个磁盘上，这样池就不会丢失一个磁盘。
pool-change-attach-title = 将磁盘添加到 { $name }
pool-change-attach-hint = 选择至少与池磁盘一样大的磁盘。复制在后台运行；游泳池仍然可用。
pool-change-attach-confirm = 删除并添加
pool-change-attach-done = { $name } 正在装入新磁盘
pool-change-upgrade = 更换更大的磁盘
pool-change-upgrade-why = 一次交换一个磁盘，同时池保持其保护。一旦组中的每个磁盘都变大，池就会自行增长。
pool-change-upgrade-title = 将 { $name } 磁盘替换为更大的磁盘
pool-change-upgrade-hint = 旧磁盘将继续使用，直到新磁盘拥有完整副本，然后它会保留旧数据到池中，直到您将其删除。用同样的方法更换其他的。
pool-change-upgrade-old = 待取出的磁盘
pool-change-upgrade-new = 可放入更大的磁盘
pool-change-upgrade-confirm = 擦除新磁盘并更换
pool-change-upgrade-done = { $name } 现在使用更大的磁盘
pool-change-special = 为文件夹列表和小文件添加快速 SSD
pool-change-special-why = 将池的元数据和文件（最多 64 KB）放在快速 SSD 上。仅镜像：如果丢失，则整个池都会丢失。
pool-change-special-title = 将快速 SSD 添加到 { $name }
pool-change-special-hint = 选择两个或三个SSD；他们变成了一面镜子。文件夹列表和小文件变得更快。
pool-change-special-warning = 特殊的 vdev 永远成为池的一部分。如果其所有磁盘都出现故障，则 { $name } 中的每个文件都会丢失，即使在其他磁盘上也是如此。使用好的 SSD，切勿使用 USB 磁盘。
pool-change-special-confirm = 擦除并添加 SSD
pool-change-special-done = 添加到 { $name } 的快速 SSD
pool-change-remove-cache-title = 从 { $name } 中删除读取缓存？
pool-change-remove-cache-hint = 不会丢失任何内容：缓存仅保存副本。磁盘会保留其旧数据，直到您将其删除。
pool-change-remove-cache-confirm = 移除
pool-change-remove-cache-done = 读取缓存已从 { $name } 中删除
pool-change-delete = 删除该池
pool-change-delete-why = 删除池及其共享并释放其磁盘。磁盘可能仍保留可读数据，直到您将其删除。
pool-change-delete-title = 删除{ $name }？
pool-change-delete-hint = 该评论列出了取决于 { $name } 的内容。首先删除其共享和使用它的应用程序。
pool-change-delete-warning = { $name } 中的每个文件、快照和备份都将被永久删除。首先复制您需要的任何内容。
pool-change-delete-type = 输入 { $name } 进行确认
pool-change-delete-confirm = 删除池
pool-change-delete-done = { $name } 已删除；它的磁盘可能仍然保存可读数据，直到您删除它们
step-pool-add = 添加磁盘…
step-pool-expand = 开始扩张……
step-pool-mirror = 连接磁盘…
step-pool-remove-device = 取出磁盘…
step-pool-stop-apps = 停止并删除其应用程序…
step-pool-remove-shares = 删除其股份…
step-pool-destroy = 正在删除池…
step-disk-erase = 正在擦除磁盘…
plan-step-checking-disks = 检查磁盘是否是您选择的磁盘
plan-step-pool-add = 将磁盘添加到池中
plan-step-pool-expand = 将 RAIDZ 扩宽 1 个磁盘；它在后台完成
plan-step-pool-mirror = 连接磁盘；复制在后台完成
plan-step-pool-remove-device = 将缓存磁盘从池中取出
plan-step-pool-stop-apps = 停止并删除使用它的应用程序
plan-step-pool-remove-shares = 删除其股份
plan-step-pool-destroy = 删除池
plan-step-disk-erase = 擦除整个磁盘
plan-added = 添加
plan-cache-safe = 缓存仅保存副本：丢失它永远不会丢失数据。
plan-special-risk = 失去这个特殊的 vdev 就会失去整个池。它是一个镜像，因此其中一个磁盘可以安全地发生故障。
plan-no-redundancy = 该池不保留任何副本：丢失任何磁盘都会丢失所有内容。
plan-expands = 扩展之前写入的文件将保留其旧的奇偶校验布局，直到被重写。
plan-destroys = 池中的所有内容都将被删除。
plan-removes-shares = 删除的股份：{ $shares }
plan-removes-apps = 已删除的应用程序（此池中的数据已删除）：{ $apps }
plan-removes-backups = 此处保存的设备备份将被删除：{ $dataset }
plan-removes-datasets = 已删除的数据集：{ $datasets }
plan-removes-snapshots = { $count ->
    [one]已删除一张快照
   *[other]{ $count } 快照已删除
}
plan-upgrade = 旧磁盘保留在池中，直到新磁盘拥有完整副本。
plan-removed-disks = 离开泳池

## Files

files-title = 文件
files-description = 您可以打开共享中的文件，就像您的电脑通过网络看到它们一样。
files-share = 共享
files-location = 位置
files-upload = 上传
files-new-folder = 新建文件夹
files-no-shares = 尚未开放股票
files-no-shares-hint = 管理员授予您访问“共享”页面的权限。
files-read-only = 您可以从 { $share } 查看和下载，但不能更改它。
files-empty = 此文件夹为空。
files-empty-writable = 该文件夹是空的。将文件拖放到此处或使用“上传”。
files-drop-hint = 将文件拖放到此处以将其上传到此文件夹。
files-name = 名称
files-size = 大小
files-modified = 修改的
files-select-all = 选择所有内容
files-select = 选择{ $name }
files-selected = { $count ->
    [one]已选择 1 个
   *[other]已选择 { $count }
}
files-download = 下载
files-rename = 重命名
files-move = 移动
files-delete = 删除
files-restore = 恢复
files-snapshots = 早期版本
files-other-snapshot = 另一次
files-snapshots-title = { $share } 的早期版本
files-snapshots-hint = 快照使共享保持原样。打开一个即可查看并从中恢复文件。
files-snapshots-none = 还没有快照。在“快照”页面上为此共享的数据集启用它们。
files-in-snapshot = 您正在查看此共享，因为它位于 { $when } 上。它是只读的；选择文件并恢复它们。
files-back-to-now = 回到现在
files-snapshot-manual = 手工拍摄：{ $name }
files-uploads = 上传中
files-move-to = 移至
files-move-no-folders = 这里没有文件夹。
files-mkdir-title = 新建文件夹
files-mkdir-confirm = 创建
files-mkdir-done = 文件夹已创建
files-rename-title = 重命名“{ $name }”
files-rename-confirm = 重命名
files-rename-done = 更名
files-move-title = { $count ->
    [one]移动“{ $name }”
   *[other]移动 { $count } 项目
}
files-move-confirm = 搬到这里
files-move-done = { $count ->
    [one]搬家了
   *[other]{ $count } 项目已移动
}
files-delete-title = { $count ->
    [one]删除“{ $name }”？
   *[other]删除 { $count } 项吗？
}
files-delete-body = 删除的文件将永远消失。
files-delete-body-snapshots = 您可以在保留快照的同时从早期版本中取回它们。
files-delete-confirm = 删除
files-delete-done = { $count ->
    [one]已删除
   *[other]{ $count } 项已删除
}
files-restore-title = { $count ->
    [one]恢复“{ $name }”？
   *[other]恢复 { $count } 项目？
}
files-restore-body = 它们被复制回 { $when } 上。现在保留同名文件；恢复的副本有一个编号。
files-restore-confirm = 恢复
files-restored = { $count ->
    [one]已恢复
   *[other]{ $count } 项目已恢复
}

## Maintenance

settings-maintenance = 维护
settings-logs = 日志
settings-logs-hint = 服务器记录的内容，最新的最后。当某些东西不起作用时很有用。
settings-logs-source = 哪些日志
settings-logs-show = 显示
settings-logs-refresh = 刷新
settings-logs-empty = 没有记录任何内容。
settings-logs-problems = 警告和错误
settings-logs-server = enzimOS 服务器
settings-logs-storage = 池和磁盘
settings-logs-shares = 股份
settings-logs-network = 网络和 VPN
settings-logs-apps = 应用程序
settings-logs-vms = 虚拟机
settings-logs-updates = 更新
settings-restart = 重新启动
settings-restart-hint = 应用程序和共享完全停止并自行重新启动。
settings-restart-button = 重新启动
settings-restart-title = 重新启动{ $server }？
settings-restart-done = 重新启动；仪表板会在一两分钟后返回
settings-shutdown = 关机
settings-shutdown-hint = 关闭服务器。使用电源按钮再次启动它。
settings-shutdown-button = 关机
settings-shutdown-title = 关闭{ $server }？
settings-shutdown-done = 正在关闭
step-power-restart = 正在重新启动…
step-power-shutdown = 正在关闭…
plan-step-power-restart = 几秒钟后重新启动
plan-step-power-shutdown = 几秒钟后关闭
plan-power-restart = 在服务器恢复之前（通常是一两分钟），共享和应用程序将不可用。
plan-power-shutdown = 共享、应用程序和备份都会停止，直到有人使用电源按钮再次打开服务器。
plan-power-apps-restart = 这些应用程序停止并重新启动：{ $apps }
plan-power-apps-shutdown = 这些应用程序停止：{ $apps }

## Notification agents

alerts-title = 通知
alerts-description = 除了此仪表板和配对电脑之外，服务器还告诉您有关故障磁盘、池、更新和应用程序的信息。
alerts-add = 添加通知服务
alerts-unavailable = 无法加载通知服务
alerts-none = 仅告知此仪表板和配对的电脑
alerts-none-hint = 添加电子邮件、ntfy 或 Pushover 等电话应用程序或聊天功能，以便您了解外出时遇到的问题。
alerts-test = 测试
alerts-test-sent = 通过 { $name } 发送测试
alerts-test-failed = { $name } 无法发送测试
alerts-saved = { $name } 已保存
alerts-removed = { $name } 已删除
alerts-remove = 移除
alerts-save = 保存
alerts-save-test = 保存并发送测试
alerts-failing = 失败
alerts-off = 关闭
alerts-last-failed = 上次发送失败：{ $error }
alerts-kind = 服务
alerts-name = 名称
alerts-optional = （选修的）
alerts-secret-kept = 已保存；留空以保留它
alerts-min-level = 等级
alerts-level-info = 一切
alerts-level-success = 一切
alerts-level-warning = 警告和错误
alerts-level-error = 仅错误
alerts-events = 给我
alerts-enabled = 发送通知
alerts-summary = 每日总结
alerts-summary-hint = 池、磁盘、应用程序和每日一次的每日警告，发送给已勾选“每日摘要”的服务。
alerts-summary-never = 绝不
alerts-summary-saved = 每日摘要在 { $hour }
alerts-summary-off-saved = 没有每日总结
alerts-kind-smtp = 电子邮件
alerts-kind-ntfy = ntfy
alerts-kind-gotify = 戈蒂菲
alerts-kind-pushover = 推倒
alerts-kind-discord = 不和谐
alerts-kind-telegram = 电报
alerts-kind-slack = 松弛
alerts-kind-webhook = 网络钩子
alerts-kind-smtp-hint = 通过邮件提供商的 SMTP 服务器发送电子邮件。大多数人都需要应用程序密码，而不是普通密码。
alerts-kind-ntfy-hint = 推送到手机上的 ntfy 应用程序。选择一个没人会猜到的主题名称，或者使用您自己的带有令牌的 ntfy 服务器。
alerts-kind-gotify-hint = 推送到您自己的 Gotify 服务器。在那里创建一个应用程序并粘贴其令牌。
alerts-kind-pushover-hint = 推送到 Pushover 应用程序。您的用户密钥位于 Pushover.net 上；在那里为令牌创建一个应用程序。
alerts-kind-discord-hint = 发布到 Discord 频道。在频道的设置中，创建一个 Webhook 并粘贴其地址。
alerts-kind-telegram-hint = 从 Telegram 机器人发送。使用 @BotFather 创建一个，向其发送一条消息，然后粘贴其令牌和您的聊天 ID。
alerts-kind-slack-hint = 通过传入的 webhook 发布到 Slack 通道。
alerts-kind-webhook-hint = 将 JSON（服务器、事件、级别、标题、正文、时间）发布到任何地址。有了秘密，每个请求都会携带一个 X-Enzimos-Signature HMAC-SHA256 标头。
alerts-field-host = SMTP服务器
alerts-field-port = 港口
alerts-field-security = 加密
alerts-field-user = 用户名
alerts-field-password = 密码
alerts-field-from = 从
alerts-field-to = 至（多个以逗号分隔）
alerts-field-server = 服务器
alerts-field-topic = 话题
alerts-field-token = 代币
alerts-field-chat = 聊天 ID
alerts-field-url = 地址
alerts-field-secret = 签名秘笈
alerts-security-starttls = STARTTLS（端口 587）
alerts-security-tls = TLS（端口 465）
alerts-security-none = 无（仅限本地中继）
alerts-event-disks = 磁盘健康状况
alerts-event-temperature = 磁盘温度
alerts-event-smart = 智能测试
alerts-event-burn-in = 磁盘烧机
alerts-event-pools = 泳池健康
alerts-event-checks = 磨砂和奇偶校验
alerts-event-power = UPS 和电源
alerts-event-network = 网络和 VPN
alerts-event-apps = 应用程序
alerts-event-automation = 自动化
alerts-event-replication = 复制
alerts-event-vms = 虚拟机
alerts-event-updates = 更新
alerts-event-backups = 备份
alerts-event-devices = 配对电脑
alerts-event-system = 其他
alerts-event-summary = 每日总结

## Logs, diagnostics, disk checks and burn-in

settings-logs-since = 从
settings-logs-since-hour = 最后一小时
settings-logs-since-day = 最后一天
settings-logs-since-boot = 自从服务器启动以来
settings-logs-since-week = 上周
settings-logs-since-all = 一切都保留了
settings-logs-search = 搜索
settings-logs-search-hint = 要寻找的单词
settings-logs-save = 另存为文件
settings-diagnostics = 诊断
settings-diagnostics-hint = 与帮助您的人共享一个文件：日志、存储、磁盘报告和版本。姓名、账户、序列号和地址均被删除。
settings-diagnostics-download = 下载
disk-checks-title = 磁盘检查
disk-checks-description = 磁盘在继续工作时会进行自我测试，当磁盘温度过高时，服务器会发出警告。
disk-checks-unavailable = 无法加载磁盘检查
disk-checks-short = 快速自检
disk-checks-short-hint = 每盘大约两分钟；检查磁盘的电子设备及其表面样本。
disk-checks-long = 全面自检
disk-checks-long-hint = 读取整个磁盘；大磁盘上的小时数。它在后台运行并稍微减慢磁盘速度。
disk-checks-temperatures = 当磁盘达到 (°C) 时发出警告
disk-checks-hdd-warning = 硬盘：温热
disk-checks-hdd-critical = 硬盘：太热
disk-checks-ssd-warning = SSD：温暖
disk-checks-ssd-critical = SSD：太热
disk-checks-save = 保存
disk-checks-saved = 已保存磁盘检查
disk-checks-not-saved = 磁盘检查未保存
disk-smart-none = 该磁盘报告没有 SMART 数据
disk-smart-none-hint = USB 机柜和虚拟磁盘通常会隐藏它。其健康状况是无法观察的。
disk-temperature = 温度
disk-hours = 已通电
disk-hours-value = { $hours } 小时
disk-years = { $years } 年
disk-health = 健康
disk-test-short = 运行快速测试
disk-test-long = 运行完整测试
disk-test-unsupported = 该磁盘无法运行自检。
disk-test-running = 自检正在运行：剩余 { $remaining }%
disk-test-started-short = 快速自检开始
disk-test-started-long = 全面自检开始
disk-test-minutes = 磁盘预计需要 { $minutes } 分钟。
disk-tests = 自检
disk-tests-none = 尚未记录自检。
disk-test-kind = 测试
disk-test-result = 结果
disk-test-at = 什么时候
disk-test-hours = 在 { $hours } 小时
disk-attributes = { $count ->
    [one]1 智能属性
   *[other]{ $count } 智能属性
}
disk-attribute = 属性
disk-attribute-value = 价值
disk-attribute-worst = 最差
disk-attribute-threshold = 临界点
disk-attribute-raw = 生的
burn-in = 老化
burn-in-why = 在将数据信任给该磁盘之前先测试该磁盘
burn-in-why-hint = 新的或二手的磁盘最常在使用的第一周内出现故障。现在，老化发现了这一点。
burn-in-start = 烧在…
burn-in-again = 再次燃烧……
burn-in-title = 烧入 { $model }
burn-in-explain = 服务器写入并读回整个磁盘，然后磁盘运行完整的自检。显示磨损的计数器在前后进行比较。同时您可以使用服务器；该磁盘在结束之前无法加入池。
burn-in-mode = 测试
burn-in-mode-write = 写入并检查（擦除磁盘）
burn-in-mode-read = 只读（保留上面的内容）
burn-in-mode-write-hint = 整个磁盘有四种模式：这里大约 { $hours } 小时，加上自检。对新磁盘的彻底测试。
burn-in-mode-read-hint = 读取每个块一次：大约 { $hours } 小时，加上自检。找到不可读的区域，但不找到薄弱的区域。
burn-in-confirm-write = 擦除并刻录
burn-in-confirm-read = 开始
burn-in-started-toast = 老化开始；当它结束时你会被告知
burn-in-phase-badblocks = 测试每个块
burn-in-phase-smart = 等待磁盘完全自检
burn-in-phase-done = 正在完成
burn-in-started = 开始 { $when } · { $mode }
burn-in-stop = 停止
burn-in-stop-title = 停止烧机？
burn-in-stopped-toast = 老化已停止
burn-in-result-passed = 老化已通过
burn-in-result-failed = 烧机失败
burn-in-result-stopped = 烧机在结束前停止
burn-in-badge-passed = 通过老化
burn-in-badge-failed = 烧机失败
burn-in-badge-stopped = 已停止
burn-in-badge-running = 老化{ $percent }%
burn-in-counter = 柜台
burn-in-before = 前
burn-in-after = 后
burn-in-bad-blocks = 发现坏块
burn-in-counter-reallocated = 替换的扇区
burn-in-counter-pending = 不稳定的行业
burn-in-counter-uncorrectable = 无法读取的扇区
burn-in-counter-crcErrors = 电缆错误
burn-in-counter-mediaErrors = 介质错误
burn-in-smart-test = 全面自检
burn-in-smart-passed = 通过
burn-in-smart-failed = 失败
burn-in-smart-unavailable = 不可用
step-smart-test = 开始自检…
step-burn-in-start = 开始烧机……
step-burn-in-stop = 停止烧屏…
plan-step-smart-test = 开始自检
plan-step-burn-in-start = 在后台开始老化
plan-step-burn-in-stop = 停止烧机
plan-burn-in-estimate = 大约 { $hours } 小时
plan-takes = 需要
alerts-change = 更改 { $name }
alerts-remove-title = 删除 { $name }？
alerts-remove-body = 服务器停止在那里发送通知。其设置和机密均被删除。
alerts-needs-fields = 填写不可选的字段。
alerts-needs-event = 勾选至少一件要发送的内容。
alerts-summary-needs-service = 先添加一个服务
alerts-allow-lan = 允许本地网络
alerts-allow-lan-warning = 允许交付到私有 LAN 地址 (RFC1918 / ULA)，用于自托管 ntfy、Gotify、webhooks 或邮件中继。环回和链路本地地址仍然被阻止。
settings-maintenance-description = 日志、备份、重启和关闭。
disk-checks-hdd = 硬盘
disk-checks-ssd = SSDs
disk-checks-temperature-hint = 温馨提示；太热是一个错误。
disk-checks-warm = 温暖的
disk-checks-hot = 太热了
disk-checks-invalid = 温度必须低于太热，即 25 至 95 °C。
disk-test-quick = 快的
disk-test-full = 满的
disk-test-passed = 通过
disk-test-just-now = 现在
disk-test-hours-ago = { $hours ->
    [one]一小时前
   *[other]{ $hours } 小时前
}
disk-test-days-ago = { $days } 天前


## Power: UPS, power button, disk spin-down
power-title = 电源
power-description = 电源故障时会发生什么、电源按钮的作用以及闲置硬盘驱动器何时休息。
power-unavailable = 电源设置不可用
power-ups = UPS
power-ups-off-hint = UPS 在短暂断电时保持服务器运行，并使其在电池耗尽之前完全关闭。
power-ups-unreachable = 服务器无法连接 UPS
power-ups-state-mains = 在主电源上
power-ups-state-battery = 使用电池
power-ups-state-low = 电池电量低
power-ups-state-unknown = 状态未知
power-ups-charge = { $n }% 已充电
power-ups-runtime = 电池供电约 { $n } 分钟
power-ups-badge-mains = 电源
power-ups-badge-battery = 使用电池
power-ups-badge-low = 电池电量低
power-ups-badge-unknown = 未知
power-ups-badge-unreachable = 无法到达
power-ups-shutting-down = 正在关闭
power-ups-replace = 更换电池
power-ups-set-up = 设置…
power-ups-change = 改变…
power-ups-title = UPS
power-ups-connection = 服务器如何读取UPS
power-ups-mode-off = 无不间断电源
power-ups-mode-usb = USB 电缆
power-ups-mode-network = 通过网络
power-ups-mode-off-hint = 服务器不监视 UPS。
power-ups-mode-usb-hint = UPS 的 USB 电缆已插入此服务器。大多数 APC、Cyber​​Power 和 Eaton 型号均可使用。
power-ups-mode-network-hint = 另一台机器（NAS、路由器或其他服务器）连接到 UPS 并与 NUT 共享。
power-ups-host = 机器共用UPS
power-ups-port = 港口
power-ups-name = 该机器上的 UPS 名称
power-ups-name-hint = 经常“起起落落”。另一台机器的设置显示它。
power-ups-user = 用户
power-ups-password = 密码
power-ups-rules = 关闭电池
power-ups-rules-hint = 一旦达到其中任何一个，服务器就会彻底关闭。应用程序和共享首先停止。
power-ups-rule-charge = 当电池电量降至
power-ups-rule-runtime = 当电池还剩这么长时间时
power-ups-rule-after = 使用电池运行一段时间后
power-ups-rule-off = 绝不
power-ups-no-rule = 没有任何规则，服务器会一直运行，直到 UPS 自行切断电源。
power-ups-computers = 同一台 UPS 上的电脑
power-ups-computers-hint = 这些配对的电脑也被告知要在服务器之前关闭。使用自己的电池运行的笔记本电脑可以保持开启状态。
power-ups-computers-none = 尚未配对的电脑。
power-ups-share = 在网络上共享此 UPS
power-ups-share-hint = 同一UPS上的其他机器可以监视它并及时关闭（NUT，端口3493）。
power-ups-share-server = 服务器
power-ups-share-ups = UPS名称
power-ups-share-after-save = 保存后，地址和密码将出现在此处。
power-ups-save = 保存
power-ups-saved = 已保存 UPS 设置
power-ups-turned-off = 服务器不再监视 UPS
power-button = 电源按钮
power-button-hint = 短按的作用是什么。按住它总是会关闭服务器。
power-button-poweroff = 关机
power-button-reboot = 重新启动
power-button-ignore = 没有什么
power-spin-down = 降低闲置硬盘转速
power-spin-down-hint = 闲置的硬盘消耗更少的电量并且运行温度更低。休息后打开第一个文件需要几秒钟。
power-spin-down-none = 没有硬盘需要减速； SSD不需要休息。
power-spin-never = 绝不
power-minutes = { $n } 分钟
power-hours = { $n ->
    [one]1小时
   *[other]{ $n } 小时
}
power-disk-default = 默认 ({ $time })
power-disk-spin-down = { $disk } 减速
power-disk-asleep = 休息
power-disk-refused = 该驱动器不接受旋转计时器
power-save = 保存电源设置
power-saved = 已保存电源设置
power-not-saved = 电源设置未保存
disk-asleep = 休息

## Settings backup
config-backup = 设置备份
config-backup-hint = 将账户、共享、池、应用程序和通知保存在一个加密文件中，因此可以以相同的方式设置新的系统磁盘。不包括池上的文件。
config-backup-download = 下载…
config-backup-title = 下载设置备份
config-backup-intro = 选择一个密码来加密文件。您需要它来恢复；没有人能为你恢复它。
config-backup-passphrase = 密码短语
config-backup-passphrase-hint = 至少 12 个字符。一些不相​​关的词效果很好。
config-backup-confirm = 再次输入密码
config-backup-password = 您当前的密码
config-backup-short = 至少使用 12 个字符。
config-backup-differ = 密码不匹配。
config-backup-done = 设置备份已下载
config-backup-done-hint = 将其及其密码保存在该服务器以外的其他地方。

## Restore at setup
setup-restore-question = 从旧系统磁盘迁移？
setup-restore = 恢复设置备份
setup-restore-again = 再次恢复备份
setup-restore-discard = 放弃未完成的恢复
setup-restore-discarded = 未完成的恢复将被丢弃。它的泳池依然存在；它的共享会关闭，直到您再次设置它们为止。现在设置服务器。
restore-title = 恢复设置备份
restore-intro = 按照原来的方式设置此服务器：账户、共享、池、应用程序和通知从文件返回。
restore-file = 设置备份文件
restore-pick-file = 选择备份文件。
restore-passphrase = 备份密码
restore-read = 读取备份
restore-reading = 阅读…
restore-new-instead = 重新开始
restore-check-title = 恢复这个备份吗？
restore-check-intro = 保存于 { $server }、{ $date }。
restore-accounts = 账户
restore-admin = { $name }（管理员）
restore-pools = 泳池
restore-shares = 股份
restore-apps = 应用程序
restore-notifications = 通知
restore-ups = UPS
restore-none = 无
restore-apply = 恢复
restore-restoring = 正在恢复…
restore-done-title = 设置已恢复
restore-done-intro = 使用您账户的旧密码登录。
restore-apps-starting = { $apps }（开始，可能需要几分钟）
restore-needs-attention = 需要你的关注
restore-pair-again = 配对的电脑和链接服务器需要再次配对。
restore-sign-in = 登录
restore-back = 返回
restore-choose = 选择文件…
restore-no-file = 未选择文件
power-drives = { $n ->
    [one]1 个硬盘
   *[other]{ $n } 硬盘
}
power-drives-own = { $n } 与{ $n ->
    [one]自己的设定
   *[other]他们自己的设置
}
power-drives-resting = { $n } 现在休息
power-disk-pool = 池 { $pool }
power-ups-show = 显示密码
power-ups-hide = 隐藏密码
power-ups-copy = 复制密码
power-ups-copied = 密码已复制
restore-connect-first = 在开始之前连接池的磁盘：磁盘未连接的池及其共享将被排除在外。
restore-pool-found = 找到磁盘
restore-pool-missing = 磁盘未连接
restore-pool-array = 设置后再次采用
restore-pool-restored = 已恢复
restore-pool-skipped = 没有恢复
restore-disks-missing = { $pools } 的磁盘未连接
restore-disks-missing-hint = 连接它们并再次读取备份，或者在没有它们的情况下进行恢复并稍后从导入中导入它们。
restore-pool-not-connected = 池 { $pool } 未恢复，因为其磁盘未连接。连接它们，然后从导入中添加。
restore-array-again = 当您再次从导入中采用数组 { $pool } 时，它会返回。
restore-pool-failed = 无法导入池 { $pool } ({ $why })。
config-backup-done-file = 保存为 { $file }。
burn-in-badge-incomplete = 烧机不完整
burn-in-result-incomplete = 烧机不完整
restore-pool-other-system = 被另一个系统使用
restore-pool-imported = 已经在这里了
restore-pool-conflict = 名称已被使用
restore-pool-conflict-notice = 连接了同名的不同池 ({ $pools })。断开连接，然后再次读取备份。
restore-pool-not-approved = 池 { $pool } 未导入，因为未选择它。您可以稍后从“导入”中添加它。
restore-approve-title = 另一个系统上次使用的池
restore-approve-hint = 在导入这些池之前，请确保其他系统已关闭。如果您不确定，可以稍后导入它们。
restore-approve-pool = 导入 { $pool }

## Network
net-title = 网络
net-description = 服务器的名称、其与家庭网络的连接以及从其他地方访问它的方式。
net-unavailable = 网络设置不可用
net-name-title = 名称
net-name-hint = 家庭网络上的电脑将其访问为 { $host }。
net-rename = 重命名…
net-rename-title = 重命名服务器
net-rename-name = 新名称
net-rename-hint = 小写字母、数字和连字符，例如“attic”。
net-rename-effect-address = 仪表板移至新名称；您在那里再次登录。
net-rename-effect-certificate = 服务器获得新证书。信任旧浏览器的浏览器需要新浏览器，新浏览器将在下一个屏幕上提供。
net-rename-effect-devices = 已配对的电脑会自动切换；关闭的必须重新配对。
net-renamed-title = 服务器现在是 { $name }
net-renamed-body = 打开位于 { $host } 的仪表板。已告知配对电脑。
net-renamed-ca = 如果您的浏览器信任旧证书，请下载新证书并以同样的方式信任它。
net-renamed-download = 下载新证书
net-renamed-open = 打开{ $host }
net-interfaces = 连接
net-interfaces-hint = 服务器如何插入您的家庭网络。更改后，您有两分钟的时间保留它，否则将被撤销。
net-primary = 主要连接
net-settings = 设置…
net-remove = 消除…
net-remove-title = 删除 { $name }？
net-kind-ethernet = 有线
net-kind-wifi = Wi-Fi
net-kind-bond = 纽带
net-kind-bridge = 桥
net-kind-vlan = VLAN
net-kind-wireguard = 线卫
net-state-connected = 已连接
net-state-connecting = 正在连接
net-state-disconnected = 未连接
net-state-unavailable = 无电缆
net-state-unmanaged = 在别处管理
net-gbps = { $n } 千兆位/秒
net-mbps = { $n } 兆比特/秒
net-port-of = { $name } 的一部分
net-ports = 端口 { $ports }
net-vlan-on = { $parent } 上的 VLAN { $id }
net-auto = 自动
net-fixed = 固定的
net-off = 关闭
net-address = 地址
net-address-hint = 带有其前缀，例如 192.168.1.20/24。
net-gateway = 网关
net-dns = DNS 服务器
net-dns-override = DNS 服务器（可选）
net-dns-hint = 用逗号分隔。空：路由器的。
net-auto-hint = 路由器给出地址 (DHCP)。将其保留在那里以保持不变。
net-v6-off-hint = 服务器不会在此连接上使用 IPv6 。
net-mtu = MTU
net-mtu-hint = 空为自动。如果网络上的每个设备都支持巨型帧，则为 9000。
net-revert-note = 如果仪表板随后无法到达服务器，则旧设置会在两分钟后自行恢复。
net-address-title = { $name } 的设置
net-review-title = 换网络？
net-apply = 应用
net-applied = 已应用。请在两分钟内完成此页面的更改。
net-bond-add = 同时使用两根电缆…
net-bond-title = 一起使用电缆 ({ $name })
net-bond-mode = 模式
net-bond-active-backup = 故障转移
net-bond-lacp = 链路聚合 (LACP)
net-bond-balance-alb = 负载均衡
net-bond-active-backup-hint = 一根电缆承载流量；如果失败，另一个人会接手。适用于任何开关。
net-bond-lacp-hint = 这些电缆协同工作以获得更多带宽。交换机必须支持 LACP 并为这些端口打开它。
net-bond-balance-alb-hint = 在没有交换机支持的情况下通过电缆传播流量。
net-bond-members = 连接
net-vlan-add = 添加 VLAN…
net-vlan-title = 添加VLAN
net-vlan-parent = 开启
net-vlan-id = VLAN ID
net-vlan-id-hint = 1 到 4094，如交换机上设置的那样。
net-share-title = 与虚拟机和应用程序共享
net-share-description = 有线连接上的桥让虚拟机和应用程序在家庭网络上拥有自己的地址。
net-share = 与虚拟机和应用程序共享网络连接
net-share-on = 在 { $port } 上桥接 { $name }。
net-share-off = 离开。 VM 使用自己的专用网络。
net-share-title-dialog = 共享网络连接？
net-share-confirm = 共享
net-share-stop-title = 停止共享网络连接？
net-share-stop = 停止分享
net-pending-title = 保留新的网络设置吗？
net-pending-body = 更改：{ $what }。如果您不保留它们，旧设置将返回到 { $time } 中。
net-reconnecting = 正在重新连接到服务器…
net-keep = 保持
net-undo = 撤销
net-kept = 保留新的网络设置
net-undone = 旧的网络设置又回来了
net-decide-failed = 那不起作用
net-tailscale-title = 使用 Tailscale 从任何地方到达它
net-tailscale-hint = 安装 Tailscale 应用程序：服务器无需在路由器上打开端口即可加入您的 tailnet。
net-tailscale-open = 获取尾鳞…
plan-net-interface = 联系
plan-net-fixed = { $address }，网关 { $gateway }
plan-net-bond = 纽带
plan-net-address-from = 取地址为
plan-net-bridge = 桥
plan-net-bridge-detail = { $port } 上的服务器连接移至共享桥 ({ $name })。
plan-net-remove = 删除
plan-net-ports-back = { $ports } 恢复自己的连接
plan-net-cuts-off = 该连接承载着仪表板：在进行更改时它会暂时断开。
plan-net-revert = 如果仪表板随后无法到达服务器，旧设置将在 { $seconds } 秒后恢复。

## VPN
vpn-title = VPN (WireGuard)
vpn-description = 远离家乡到达服务器。配对电脑自动连接；在此添加手机和其他笔记本电脑。
vpn-unavailable = VPN 设置不可用
vpn-off = 关闭
vpn-off-hint = 打开它即可从任何地方访问仪表板、共享和应用程序。
vpn-set-up = 设置…
vpn-change = 改变…
vpn-on = 于 { $endpoint } 开启
vpn-reach-server = 对等点仅到达此服务器。
vpn-reach-lan = 对等点到达此服务器和家庭网络 ({ $networks })。
vpn-not-running = 未运行
vpn-router = 转发路由器上的端口
vpn-router-hint = 将路由器上的 UDP 端口 { $port } 转发到此服务器，否则对等方无法从外部连接。
vpn-add = 添加手机或笔记本电脑…
vpn-peer-name = 名称
vpn-peer-name-placeholder = 安娜的电话
vpn-add-hint = 下一个屏幕显示 WireGuard 应用程序的 QR code 一次。
vpn-add-create = 创建
vpn-added-title = 连接 { $name }
vpn-added-scan = 在 WireGuard 应用程序中，添加隧道并扫描此代码，或导入文件。
vpn-added-once = 该代码保存设备的私钥。现在才显示；服务器不保留它。
vpn-added-download = 下载文件
vpn-added-done = 完成
vpn-qr = QR code 与 WireGuard 配置
vpn-peer-seen = 最后一次见到 { $when }
vpn-peer-never = 从未连接过
vpn-peer-paired = 已配对电脑
vpn-peer-remove = 移除
vpn-peer-remove-title = 从 VPN 中删除 { $name }？
vpn-peer-removed = 从 VPN 中删除 { $name }
vpn-no-peers = 还没有手机或笔记本电脑
vpn-no-peers-hint = 加一即可得到其 QR code。
vpn-settings-title = VPN
vpn-settings-save = 保存
vpn-settings-saved = VPN 设置已保存
vpn-enabled = VPN 开启
vpn-endpoint = 您家庭的互联网地址
vpn-endpoint-hint = 电话拨打的姓名或地址，例如动态 DNS 姓名。它必须到达您的路由器。
vpn-port = 港口
vpn-port-hint = 要在路由器上转发的 UDP 端口。 51820是正常的。
vpn-lan = 也能到达家庭网络
vpn-lan-hint = 同伴还可以使用家里的打印机、路由器等设备，而不仅仅是这台服务器。
plan-vpn-on = 于 { $endpoint }:{ $port } 开启
plan-vpn-off = 离开;每个对等点都断开连接
plan-vpn-lan-yes = 是的，通过该服务器
plan-vpn-lan-no = 不，仅限此服务器
net-advanced = 高级
net-rename-confirm = 重命名
net-share-explain = 服务器的有线连接转移到共享桥上，因此虚拟机和应用程序可以直接加入家庭网络。
net-share-effect-move = 服务器保留其地址；路由器看到相同的设备。
net-share-effect-drop = 进行更改时，仪表板会暂时下降。
net-share-effect-vms = 设置为“家庭网络”的虚拟机和应用程序从路由器获取地址。
vpn-peers = 手机和笔记本电脑
vpn-peer-remove-button = 消除…
nav-automation = 自动化

## Virtual machines

nav-vms = 虚拟机
nav-system-devices = 系统设备
vms-title = 虚拟机
vms-description = { $count ->
    [0]在该服务器上运行Windows、Linux等系统
   *[other]{ $count } 的 { $running } 正在运行
}
vms-machines = 机器
vms-library = ISO 库
vms-new = 新虚拟机
vms-unavailable = 虚拟机不可用
vms-no-kvm = 该服务器无法运行虚拟机
vms-none = 还没有虚拟机
vms-none-hint = 从 ISO 库中的安装程序映像创建一个。
vms-need-pool = 虚拟机位于池中。首先创建一个池。
vms-jobs = 进行中
vms-templates = 模板
vms-templates-hint = 新虚拟机的起点。模板无法启动。
vms-autostart-badge = 随服务器启动
vm-size = { $cpus ->
    [one]1 CPU
   *[other]{ $cpus } CPU
}· { $memory }
vm-state-running = 正在运行
vm-state-paused = 已暂停
vm-state-shuttingDown = 正在关闭
vm-state-stopped = 关闭
vm-state-crashed = 坠毁
vm-state-unavailable = 不可用
vm-os-windows11 = Windows 11
vm-os-linux = Linux
vm-os-generic = 其他系统
vm-os-windows11-hint = UEFI 与 Secure Boot、TPM 和 VirtIO 驱动程序
vm-os-linux-hint = 当前每个发行版都支持的快速 virtio 设备
vm-os-generic-hint = 无需额外驱动程序即可工作的模拟设备
vm-template = 模板
vm-back = 返回虚拟机
vm-unavailable = 该虚拟机不可用
vm-tabs = 虚拟机
vm-tab-overview = 概览
vm-tab-console = 屏幕
vm-tab-hardware = 硬件
vm-tab-snapshots = 快照
vm-tab-backups = 备份
vm-tab-logs = 日志
vm-tab-settings = 设置
vm-about = 关于
vm-addresses = 网络地址
vm-no-address = 尚未报告地址
vm-overview-stopped = 虚拟机运行时会出现实时数据。
vm-change = 改变…
vm-remove = 移除
vm-save = 保存
vm-saved = 已保存
vm-next = 下一步
vm-working = 在职的…
vm-used-by = 由 { $vms } 使用
vm-rate = { $rate }/s
vm-plan-vm = 虚拟机
vm-name = 名称
vm-name-hint = 小写字母、数字和破折号，以字母开头。
vm-name-invalid = 使用小写字母、数字和短划线，以字母开头。
vm-name-taken = 存在具有此名称的虚拟机。
vm-pool = 存储池
vm-pool-hint = VM 的磁盘、固件设置和 TPM 保存在此处，因此快照和备份包含它们。
vm-deleted = { $name } 已删除

## Power

vm-action-start = 开始
vm-action-shutdown = 关机
vm-action-reboot = 重新启动
vm-action-pause = 暂停
vm-action-resume = 继续
vm-action-force-off = 强制关闭
vm-action-reset = 重置
vm-power-done-start = { $name } 正在开始
vm-power-done-shutdown = { $name } 正在关闭
vm-power-done-reboot = { $name } 正在重新启动
vm-power-done-pause = { $name } 已暂停
vm-power-done-resume = { $name } 再次运行
vm-power-done-force-off = { $name } 已关闭
vm-power-done-reset = { $name } 已重置
vm-power-failed = { $name } 没有对此做出回应
vm-force-off-title = 强制关闭 { $name } 吗？
vm-force-off-body = 这就像拉电源线一样。 VM 中未保存的工作将丢失，并且其文件系统可能需要在下次启动时检查。

## Live figures

vm-stat-cpu = CPU
vm-stat-cpu-detail = { $count ->
    [one]其虚拟 CPU
   *[other]其 { $count } 虚拟 CPU 的数量
}
vm-stat-memory = 记忆
vm-stat-memory-detail = { $total } 的
vm-stat-disk = 磁盘
vm-stat-disk-detail = 读 { $read }/s · 写 { $write }/s
vm-stat-network = 网络
vm-stat-network-detail = ↓ { $down }/s · ↑ { $up }/s

## Screen

vm-console-idle = 未连接
vm-console-connecting = 正在连接…
vm-console-connected = 已连接
vm-console-closed = 已断开连接
vm-console-failed = 连接丢失
vm-console-off = 虚拟机已关闭
vm-console-lost = 与虚拟机屏幕的连接丢失。
vm-console-stopped = 启动虚拟机以查看其屏幕。
vm-console-cad = Ctrl+Alt+Del
vm-console-fullscreen = 全屏
vm-console-reconnect = 重新连接
vm-console-hint = 屏幕通过仪表板的安全连接进行中继。单击它即可输入；键将转到虚拟机，直到您单击外部。

## Hardware

vm-hw-stop-first = 关闭虚拟机以更改其硬件。当它运行时，您可以更改 CD/DVD 驱动器和内存（如果可调节）。
vm-hw-processor = 处理器和内存
vm-hw-cpu-value = { $count ->
    [one]1 个虚拟 CPU
   *[other]{ $count } 虚拟 CPU
}
vm-hw-topology = { $sockets } 插座 × { $cores } 核心 × { $threads } 线程
vm-hw-pinned = 固定到 { $cpus }
vm-hw-balloon-on = 可调节，以 { $current } 开头
vm-hw-balloon-off = 固定尺寸
vm-hw-hugepages = 大页面
vm-hw-tpm-on = TPM 2.0
vm-hw-tpm-off = 没有 TPM
vm-hw-storage = 磁盘和驱动器
vm-hw-disk-volume = { $id } · { $size }
vm-hw-disk-physical = { $id } · { $model }
vm-hw-disk-used = { $used } 用于泳池
vm-hw-grow = 生长…
vm-hw-passthrough = 物理磁盘
vm-hw-cdrom = CD/DVD 驱动器
vm-hw-cdrom-empty = 空的
vm-hw-cdrom-live = 在虚拟机运行时更换磁盘就像在真实驱动器中更换磁盘一样。
vm-hw-cdrom-add = 添加驱动器
vm-hw-disk-add = 添加磁盘
vm-hw-network = 网络
vm-hw-nic-add = 添加网络适配器
vm-hw-no-network = 没有网络适配器
vm-hw-mac-auto = 自动选择 MAC
vm-hw-passthrough-title = 传递的设备
vm-hw-no-passthrough = 没有 PCI 或 USB 设备
vm-hw-pci-choose = PCI 设备…
vm-hw-usb-choose = USB 设备…
vm-hw-rom = ROM { $rom }
vm-hw-folders = 共享文件夹
vm-hw-folders-hint = 服务器共享VM可以用virtiofs挂载。
vm-hw-no-folders = 没有共享文件夹
vm-hw-folder-add = 添加共享文件夹
vm-hw-folder-mount = 安装标签 { $tag }
vm-hw-read-only = 只读
vm-hw-apply = 应用
vm-hw-done = { $name } 已更改
vm-hw-cpu-title = { $name } 的处理器
vm-hw-memory-title = { $name } 的内存
vm-hw-firmware-title = { $name } 的固件
vm-hw-disk-resize = 增大磁盘
vm-hw-disk-remove = 从 { $name } 中删除该磁盘吗？
vm-hw-cdrom-title = CD/DVD 驱动器
vm-hw-cdrom-remove = 删除这个驱动器？
vm-hw-nic-title = 网络适​​配器
vm-hw-nic-remove = 删除该网络适配器？
vm-hw-pci-title = { $name } 的 PCI 设备
vm-hw-usb-title = { $name } 的 USB 设备
vm-hw-folder-remove = 停止共享此文件夹吗？
vm-firmware = 固件
vm-firmware-bios = BIOS
vm-firmware-uefi = UEFI
vm-firmware-uefiSecureBoot = UEFI 与 Secure Boot
vm-tpm = TPM 2.0
vm-tpm-hint = 模拟的 TPM，与虚拟机的磁盘一起保存。 Windows 11 需要一个。
vm-cpu-sockets = 插座
vm-cpu-cores = 核心
vm-cpu-threads = 每核线程数
vm-cpu-total = { $count ->
    [one]1 个虚拟 CPU
   *[other]{ $count } 虚拟 CPU
}
vm-cpu-total-host = { $count ->
    [one]1 个虚拟 CPU
   *[other]{ $count } 虚拟 CPU
}该服务器的 { $host }
vm-cpu-invalid = 输入至少 1 的整数。
vm-cpu-pinning = 固定到主机 CPU
vm-cpu-pinning-hint = 可选：选择 { $count } 主机 CPU，每个虚拟 CPU 一个（选择 { $chosen }）。无需固定，服务器即可自由调度它们。
vm-cpu-chip = 核心{ $core }，插座{ $socket }
vm-cpu-unpin = 不要固定
vm-memory-max = 内存 (GiB)
vm-memory-host = 该服务器有 { $total }； { $free } 现在免费。
vm-memory-balloon = 可调内存
vm-memory-balloon-hint = 服务器可以收回虚拟机未使用的内存。
vm-memory-current = 起始内存 (GiB)
vm-memory-live = 立即应用于正在运行的虚拟机。
vm-memory-hugepages = 大页面
vm-memory-hugepages-hint = 为要求较高的客人提供更快的记忆力。 VM运行时保留；不带可调内存。
vm-disk-kind = 种类
vm-disk-kind-volume = 池中的新虚拟磁盘
vm-disk-kind-physical = 整个物理磁盘
vm-disk-size = 尺寸 (GiB)
vm-disk-size-hint = { $pool } 上的空间仅在 VM 写入时使用。
vm-disk-grow-hint = 磁盘只能增长。之后在虚拟机内增加分区。
vm-disk-format = 图片格式
vm-disk-format-hint = 用于 btrfs 池。 ZFS 池始终使用卷。
vm-format-raw = 原始（最快）
vm-format-qcow2 = qcow2
vm-disk-physical = 磁盘
vm-disk-physical-hint = 虚拟机可以读取和更改其上的所有内容。
vm-disk-physical-none = 没有可用的磁盘：池中的磁盘、系统磁盘和导入的磁盘不能提供给虚拟机。
vm-disk-bus = 联系
vm-bus-virtio = VirtIO（最快）
vm-bus-sata = SATA（无需驱动程序即可工作）
vm-bus-scsi = 虚拟IO SCSI
vm-net-mode = 网络
vm-net-nat = 专用网络 (NAT)
vm-net-lan = 家庭网络
vm-net-bridge = 桥
vm-net-lan-on = 通过 { $iface } 的家庭网络
vm-net-bridge-on = 桥 { $bridge }
vm-net-nat-hint = 虚拟机通过服务器访问互联网。家庭网络上的任何内容都无法到达虚拟机。
vm-net-lan-hint = 虚拟机从路由器获取自己的地址。服务器本身无法通过这种方式访问​​它；其他设备可以。
vm-net-bridge-hint = VM 加入服务器上现有的网桥。
vm-net-interface = 有线接口
vm-net-uplink = { $name }（服务器的连接）
vm-net-bridge-name = 桥
vm-net-model = 网卡
vm-nic-virtio = VirtIO（最快）
vm-nic-e1000e = Intel e1000e（无需驱动程序即可工作）
vm-net-mac = MAC 地址
vm-net-mac-hint = 留空即可自动选择一项。
vm-pci-hint = 一个 IOMMU 组中的设备只能一起分配给一个 VM，因此选择一个即选择其组。该计划列出了其他需要了解的内容。
vm-pci-group = IOMMU 组 { $id }
vm-pci-no-group = 不在 IOMMU 组中
vm-pci-rom = 选项 ROM (vBIOS)
vm-pci-rom-none = 卡本身的
vm-pci-rom-hint = 某些 GPU 需要 ROM 文件才能在虚拟机中启动。上传 ISO 库中的 ROM。
pci-kind-gpu = GPU
pci-kind-audio = 声音的
pci-kind-usb = USB 控制器
pci-kind-network = 网络
pci-kind-storage = 存储
pci-kind-bridge = 桥
pci-kind-other = 其他
pci-no-driver = 没有司机
pci-host-use = 服务器需要它：它 { $use }
vm-usb-none = 没有连接 USB 设备。
vm-usb-detail = 端口 { $port } 上的 { $id }
vm-usb-hint = 所选设备与其 ID 相匹配，因此它会跟随 VM 到达任何端口。拔掉电源后，虚拟机仍会启动。
vm-folder-share = 共享
vm-folder-tag = 安装标签
vm-folder-tag-hint = 在 Linux 中： mount -t virtiofs { $tag } /mnt

## Snapshots and copies

vm-snap-title = { $count ->
    [0]没有快照
    [one]1 快照
   *[other]{ $count } 快照
}
vm-snap-description = 快照将磁盘、固件设置、TPM 和配置保持原样。
vm-snap-none = 在尝试有风险的事情之前先拍一张快照。
vm-snap-used = 使用 { $used }
vm-snap-while-running = 跑步时拍摄的
vm-snap-take = 拍摄快照
vm-snap-take-title = { $name } 的快照
vm-snap-taken = 拍摄的 { $name } 快照
vm-snap-label = 标签
vm-snap-label-placeholder = 更新前
vm-snap-running-hint = VM正在运行：快照就像突然断电一样。首先将其关闭以进行清洁。
vm-snap-rollback = 回滚
vm-snap-rollback-title = 回滚 { $name } 吗？
vm-snap-rollback-hint = VM 返回到 { $when } 上的状态。从那时起所做的更改都丢失了。
vm-snap-rollback-later = { $count ->
    [one]新的快照也被删除。
   *[other]{ $count } 较新的快照也被删除。
}
vm-snap-rolled-back = { $name } 已回滚
vm-snap-delete-title = 删除这个快照吗？
vm-snap-deleted = 快照已删除
vm-copies-title = 副本
vm-copies-hint = 克隆是具有相同磁盘的新虚拟机。模板是新虚拟机的起点。
vm-copies-template-hint = 根据该模板创建的新虚拟机首先作为其副本。
vm-copies-clone = 克隆
vm-copies-clone-hint = 具有新网络地址和身份的新虚拟机。
vm-copies-clone-button = 克隆…
vm-copies-clone-title = 克隆 { $name }
vm-copies-template = 另存为模板
vm-copies-template-row-hint = 无法启动的副本，用于制作更多像这样的虚拟机。
vm-copies-template-button = 另存为模板
vm-copies-template-title = 模板来自 { $name }
vm-copies-from-template = 来自此模板的新虚拟机
vm-copies-from-template-hint = 它从该模板的磁盘和硬件开始。
vm-copies-new-vm = 新虚拟机…
vm-copies-as-template = 将其设为模板
vm-copies-as-template-hint = 模板无法启动；新的虚拟机是由它们创建的。
vm-copies-done = { $name } 已创建
vm-copies-dependents = 由这个制成：{ $vms }
vm-copies-dependents-hint = 它们共享其磁盘块，因此该虚拟机在存在时无法删除。

## Backups

vm-backup-title = 备份
vm-backup-description = 池上虚拟机磁盘、固件设置、TPM 和配置的副本，每个文件都有一个 SHA-256。
vm-backup-schedule-off = 没有计划的备份
vm-backup-schedule-daily = 每天 { $hour } 前往泳池“{ $pool }”，保持 { $keep }
vm-backup-schedule-weekly = 每个 { $day } 在 { $hour } 到池“{ $pool }”，保持 { $keep }
vm-backup-schedule-hint = 当时关闭的服务器在启动时会赶上。
vm-backup-schedule-title = { $name } 的计划备份
vm-backup-schedule-on = 按计划备份
vm-backup-schedule-saved = 日程已保存
vm-backup-frequency = 多常
vm-backup-daily = 每天
vm-backup-weekly = 每周
vm-backup-weekday = 日
vm-backup-hour = 时间
vm-backup-keep = 要保留的备份
vm-backup-pool = 存储池
vm-backup-pool-hint = 备份将转到该池的 vm-backups 数据集。
vm-backup-same-pool = VM 自己的池上的备份将随该池一起丢失。如果您有一个池，请选择另一个池。
vm-backup-physical = 分配给 VM 的物理磁盘未备份。
vm-backup-now = 立即备份
vm-backup-now-title = 备份 { $name }
vm-backup-started = 正在备份 { $name }
vm-backup-list = { $count ->
    [0]无备份
    [one]1 个备份
   *[other]{ $count } 备份
}
vm-backup-none = 还没有备份。
vm-backup-where = 在泳池“{ $pool }”·{ $size }
vm-backup-incomplete = 不完整
vm-backup-files = { $count ->
    [one]1 个文件及其 SHA-256
   *[other]{ $count } 文件及其 SHA-256
}
vm-backup-restore = 恢复…
vm-backup-restore-title = 恢复备份
vm-backup-restore-hint = 将 VM 恢复为 { $when } 上的新 VM。
vm-backup-restore-name-hint = 使用新名称，或者先删除原来的虚拟机，将其恢复到原来的名称下。
vm-backup-restore-started = 正在恢复 { $name }
vm-backup-delete-title = 删除这个备份吗？
vm-backup-deleted = 备份已删除
vm-job-backup = 正在备份 { $vm }
vm-job-restore = 正在恢复 { $vm }

## Settings

vm-settings-start = 开始
vm-settings-autostart = 随服务器启动
vm-settings-autostart-on = 随服务器启动
vm-settings-autostart-off = 不从服务器启动
vm-settings-autostart-hint = 服务器存储就绪后，虚拟机将按顺序启动，最低的首先启动。
vm-settings-autostart-detail = 订购 { $order }，然后在下一个 VM 之前等待 { $delay } 秒
vm-settings-start-title = 开始 { $name }
vm-settings-order = 命令
vm-settings-order-hint = 较低的先开始。
vm-settings-delay = 之后等待（秒）
vm-settings-delay-hint = 在启动下一个虚拟机之前。
vm-settings-about = 关于此虚拟机
vm-settings-no-description = 无描述
vm-settings-description = 描述
vm-settings-description-title = 描述
vm-settings-created = 创建 { $when }
vm-settings-is-template = 这是一个模板
vm-settings-make-template = 转换为模板
vm-settings-is-template-hint = 将其恢复为虚拟机以启动它。
vm-settings-make-template-hint = 该VM本身成为模板；没有任何内容被复制。它无法再启动，并从中创建新的虚拟机。
vm-settings-template-do = 转变
vm-settings-template-undo = 制作虚拟机
vm-settings-template-do-title = 将 { $name } 转换为模板？
vm-settings-template-undo-title = 将 { $name } 重新变成虚拟机？
vm-settings-danger = 删除
vm-settings-delete = 删除此虚拟机
vm-settings-delete-hint = 其虚拟磁盘和快照将被删除。分配给它的物理磁盘不会更改。保留备份。
vm-settings-delete-button = 删除虚拟机
vm-settings-delete-title = 删除{ $name }？
vm-logs-empty = 尚未记录任何内容。
vm-logs-refresh = 刷新

## New VM

vm-create-title = 新虚拟机
vm-create-step = { $count } 的步骤 { $step }：{ $name }
vm-create-steps = 步骤
vm-create-step-os = 系统
vm-create-step-basics = 名称和安装者
vm-create-step-cpu = 处理器和内存
vm-create-step-storage = 磁盘
vm-create-step-network = 网络
vm-create-no-pool = 首先创建一个池：虚拟机位于池中。
vm-create-no-library = 首先将安装程序映像添加到 ISO 库，或使用空驱动器创建 VM。
vm-library-open = 打开 ISO 库
vm-create-iso = 安装人员图片
vm-create-no-iso = 无（空驱动器）
vm-create-iso-hint = 来自 ISO 库。
vm-iso-downloading-name = { $name }（下载中）
vm-create-drivers-offer = Windows 需要 VirtIO 驱动程序来实现快速磁盘和网络。
vm-create-drivers-download = 下载它们
vm-create-drivers-downloading = 将 VirtIO 驱动程序下载到库中。它们作为第二个驱动器连接。
vm-create-drivers-ready = VirtIO 驱动程序作为第二个驱动器连接。
vm-create-more-later = 一旦虚拟机存在，固定、大页面、直通和共享文件夹就会出现在虚拟机的“硬件”选项卡中。
vm-create-virtio-windows = 仅当您从 VirtIO 驱动器加载驱动程序（“加载驱动程序”）后，Windows 安装程序才会看到 VirtIO 磁盘。
vm-create-drives = CD/DVD 驱动器：{ $isos }
vm-create-review = 创建{ $name }？
vm-create-confirm = 创建虚拟机
vm-created = { $name } 已创建

## ISO library

vm-lib-title = ISO 库
vm-lib-setup-title = 设置 ISO 库
vm-lib-setup-hint = 安装程序映像和 GPU ROM 保存在池上的数据集中。
vm-lib-need-pool = 首先创建一个池。
vm-lib-setup = 设置
vm-lib-setup-pool-hint = 该库是该池上的数据集 vm-library。
vm-lib-ready = ISO 库已准备就绪
vm-lib-images = { $count ->
    [0]安装人员图片
    [one]1 个安装程序映像
   *[other]{ $count } 安装程序映像
}
vm-lib-description = 保存在{ $dataset }
vm-lib-empty = 图书馆空无一人
vm-lib-empty-hint = 从这台电脑上传 ISO 或通过其地址下载一个。
vm-lib-upload = 上传ISO
vm-lib-download = 下载
vm-lib-download-title = 下载 ISO
vm-lib-url = 地址
vm-lib-file-name = 另存为
vm-lib-file-name-hint = 字母、数字、点和破折号，以 .iso 结尾。
vm-lib-sha = 预期 SHA-256 （可选）
vm-lib-sha-hint = 从下载页面。如果图像不同，下载就会失败。
vm-lib-progress = { $total } 的 { $received }
vm-lib-verifying = 检查 SHA-256…
vm-lib-downloading = 正在下载
vm-lib-failed = 失败
vm-lib-uploading = 上传：{ $sent } / { $total }
vm-lib-uploaded = 添加了 { $name }
vm-lib-upload-failed = { $name } 未添加
vm-lib-iso-invalid-name = { $name } 不是库接受的 .iso 文件名
vm-lib-rom-invalid-name = { $name } 不是 .rom 文件
vm-lib-source = 从
vm-lib-roms = { $count ->
    [0]GPU ROM
    [one]1 GPU ROM
   *[other]{ $count } GPU ROM
}
vm-lib-roms-hint = 用于需要 1 个 2 KiB 到 4 MiB 的直通 GPU 的选项 ROM (vBIOS) 文件。
vm-lib-roms-empty = 没有 ROM 文件
vm-lib-rom-upload = 上传ROM
vm-lib-remove-title = 删除 { $name }？
vm-lib-remove-body = 该文件将从库中删除。
vm-lib-remove-failed = 文件未被删除

## System devices

devices-sys-title = 系统设备
devices-sys-description = 服务器可以提供给虚拟机的硬件
devices-sys-save = 下次开始时申请…
devices-sys-save-title = 更改服务器的启动方式？
devices-sys-saved = 已保存。重新启动服务器以应用它。
devices-sys-restart = 这些设置在服务器重新启动时应用。
devices-sys-status = 虚拟化
devices-sys-iommu-on = IOMMU 开启
devices-sys-iommu-off = IOMMU 关闭
devices-sys-iommu-on-hint = { $count } IOMMU 组。设备可以通过。
devices-sys-on = 开启
devices-sys-off = 关闭
devices-sys-cpu = 处理器
devices-sys-kvm-on = 硬件虚拟化已开启。
devices-sys-iommu-option = 让虚拟机直接使用该服务器的硬件
devices-sys-iommu-option-hint = 需要为虚拟机提供显卡或控制器。需要固件中的 VT-d（或 AMD-Vi）。
devices-sys-pci = PCI设备
devices-sys-pci-hint = 在启动时将设备绑定到 vfio-pci，这样服务器自己的驱动程序就不会占用它，而这是大多数 GPU 所需要的。一组中的设备绑定在一起。
devices-sys-pci-none = 无法列出任何 PCI 设备。
devices-sys-group-together = { $count } 设备绑定在一起
devices-sys-bind = 在启动时将 { $name } 绑定到 vfio-pci
devices-sys-usb = USB 设备
devices-sys-usb-hint = 在“硬件”选项卡中将单个 USB 设备分配给虚拟机。要提供整个 USB 控制器，请将其绑定在上面。
devices-sys-isolate = CPU 隔离
devices-sys-isolate-hint = 让服务器自己的工作远离选定的 CPU，以便固定的虚拟机运行不受干扰。服务器保留其余部分。
devices-sys-isolated = CPU { $cpus } 为 VM 保留；服务器保留 { $left }。
devices-sys-isolated-none = 没有为虚拟机保留 CPU。
devices-sys-advanced = 高级
devices-sys-acs = ACS 覆盖
devices-sys-acs-warning = 拆分板组合在一起的 IOMMU 组。它削弱了设备之间的隔离：虚拟机可以访问服务器上设备的内存。仅当您理解并接受这一点时才使用它。
devices-sys-acs-hint = 仅当您要通过的设备与服务器所需的设备共享一个组时才使用。
devices-sys-acs-unsupported = 不可用：服务器的内核不包含 ACS 覆盖补丁。

workloads-title = 应用程序和虚拟机
workloads-summary = 正在运行的 { $appsTotal } 个应用程序的 { $apps } 和 { $vmsTotal } 虚拟机的 { $vms }
overview-vms = 虚拟机
overview-vms-summary = { $vmsTotal } 的 { $vms } 正在运行
weekday-0 = 周一
weekday-1 = 周二
weekday-2 = 周三
weekday-3 = 周四
weekday-4 = 星期五
weekday-5 = 周六
weekday-6 = 星期日
vm-bus-short-virtio = 虚拟IO
vm-bus-short-sata = SATA
vm-bus-short-scsi = 虚拟IO SCSI

## Progress of VM operations
step-changing = 改变……
step-start = 开始…
step-shutdown = 要求客人关闭…
step-force-off = 将其关闭…
step-reboot = 正在重新启动…
step-reset = 正在重置…
step-pause = 暂停…
step-resume = 正在恢复…
step-deleting = 正在删除…
step-snapshotting = 拍摄快照…
step-restoring = 回到快照…
step-copying = 复制…
step-writing = 写入启动设置…
step-signing = 重建并签署内核映像…
vm-confirm-shutdown = 关闭{ $name }？
vm-confirm-reboot = 重新启动{ $name }？
vm-confirm-pause = 暂停{ $name }？
vm-confirm-body = 客户系统被要求自行执行此操作，就像按下其电源按钮一样。
vms-machines-heading = 机器
vms-library-line = { $count ->
    [one]1 个安装程序映像
   *[other]{ $count } 安装程序映像
}· { $free } 免费
vm-os-on-pool = { $os } 在泳池 { $pool } 上
vm-logs-title = 日志
vm-logs-hint = 来自虚拟化服务的技术日志，最新的最后。
vm-create-choose = 选择一项继续。
vm-cpu-count = 虚拟CPU
vm-cpu-topology = 套接字、核心和线程
vm-settings-stop-first = 首先关闭虚拟机。
vm-settings-delete-type = 输入 { $name } 进行确认
vm-snap-stop-to-roll-back = 关闭虚拟机以回滚到快照。
vm-lib-download-from = 从地址下载…
vm-lib-details = 详情
vm-lib-in-use = 由 { $vms } 使用；先删除那里才能删除它
vm-lib-retry = 再试一次
vm-lib-retry-failed = { $name } 无法再次下载
vm-lib-failed-unknown = 下载无故停止。
devices-sys-screen-title = 将服务器自己的图形交给VM？
devices-sys-screen-warning = 重启后服务器屏幕将保持黑屏。仅通过此仪表板进行管理。
devices-sys-screen-confirm = 无论如何绑定它

## Review fixes
vm-pci-console-confirm = 当该虚拟机运行时，服务器自己的屏幕保持黑暗
vm-pci-console-confirm-hint = 您选择的设备显示服务器的屏幕。在 VM 运行时通过此仪表板管理服务器。
vms-foreign-title = { $count ->
    [one]来自其他地方的 { $pool } 上的虚拟机
   *[other]来自其他地方的 { $pool } 上的 { $count } 虚拟机
}
vms-foreign-hint = { $vms }。在导入它们之前它们不会被使用：{ $reason }
vms-foreign-import = 进口…
vms-foreign-import-title = 导入 { $pool } 上的 VM？
vms-foreign-imported = 导入的虚拟机
step-importing-vms = 输入…

smart-intro = 智能池允许您为每个文件夹选择保护。经典泳池使用一种布局。
smart-safe = 安全的
smart-superSafe = 超级安全
smart-fast = 快速地
smart-safe-help = 在不同的磁盘上保留两个副本。如果两个副本均正常，则文件可以在其中一个磁盘发生故障时幸存下来。
smart-superSafe-help = 在不同的磁盘上保留三个副本。在所有副本均正常的情况下，文件可以在两个磁盘发生故障时幸存下来。
smart-fast-help = 没有保护。一个发生故障的磁盘可能会导致您失去所有 Fast 文件夹。
