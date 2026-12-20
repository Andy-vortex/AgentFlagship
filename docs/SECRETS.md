# 本机密钥存储 · Stored secrets

## 加密了什么

- 「模型服务商」里保存的 API Key。数据库 `providers.api_key` 列只存密文，格式为 `afsec:v1:` 加 base64url 编码的随机数、校验标签和密文（AES-256-GCM，每个值单独生成 96 位随机数）。
- 前缀带版本号，旧版明文和以后的新格式都能直接区分，不靠猜测。
- 会话、消息、附件、日志等其他数据没有加密，只靠下面的文件权限保护。

## 密钥文件在哪里

- 默认在 `~/.agenthub/secret.key`，与数据库 `~/.agenthub/history.db` 在同一目录，32 字节，权限 0600。
- 第一次需要加密时自动创建。它不在数据库里，也不会进入 `VACUUM INTO` 生成的备份。
- 删除或换掉这个文件后，已保存的 API Key 会显示为未填写，需要在设置里重新输入；不会报错退出，也不会把乱码当成密钥使用。长度不对的密钥文件会被改名为 `secret.key.unusable-时间戳` 保留，不会被覆盖。
- 迁移或备份时，如需保留已保存的 Key，请把 `secret.key` 与数据库分开保管。

## 文件权限

- macOS 和 Linux 上，数据目录及其中的 `logs`、`uploads` 目录设为 0700；数据库及其 `-wal`、`-shm`、升级前备份、日志、新上传的附件和密钥文件设为 0600。每次启动都会把数据目录里已有的文件收紧一遍（较早上传的附件依靠目录权限保护），修改权限失败只记日志，不影响启动。
- Windows 不使用这些权限位，由系统的用户目录权限保护。

## 能防住什么，防不住什么

- 能防住：数据库文件或备份被单独拷走、同步到云盘、附在问题报告里，而密钥文件没有一起带走。
- 防不住：以同一系统用户身份运行的其他程序。它能同时读到数据库和密钥文件，自然也能解密。
- 防不住：已经泄露出去的旧副本。

## 升级前的旧备份

- 第一次运行 1.7.0 或更高版本时，内核会先生成 `~/.agenthub/history.db.pre-1.7.0.bak`，用于回退。已有的这个备份都是在加密功能之前生成的；即使是这次升级才生成，它也早于加密这一步。所以里面的 API Key 仍是明文。
- 为了保证可以回退，内核不会修改或删除这个备份，只会把它的权限收紧到 0600。
- 确认不再需要回退后，可以自行删除它；如果怀疑它曾被拷走，请到服务商后台更换 API Key。
- 加密时会覆盖数据库中被替换的旧数据并清空 WAL；Rust 内核生成的 `history.db.schema-v<N>.bak` 升级前备份也会在启动时封存旧版明文 API Key（`history.db.pre-1.7.0.bak` 仍保持明文以便回退），同时会清理超过 10 分钟的升级备份残留临时文件（`history.db.schema-v<N>.bak.<8 位>.tmp`）。封存后的 `schema-v<N>.bak` 与主库一样，需要同目录的 `secret.key` 才能读出 Key，`secret.key` 丢失时备份里的 Key 也读不出来；用封存后的备份回退到没有加密功能的旧构建时，Key 需要重新填写（别的数据不受影响）。已知限制：如果备份文件被设成只读或正被其他程序打开，本次启动无法完成封存，会记录警告并在下次启动重试——在那之前该备份里仍是明文。更早的磁盘快照或系统备份不受影响。

## 尚未实现

- 还不支持把密钥放进系统钥匙串（macOS 钥匙串、Windows 凭据管理器、Linux Secret Service）。代码里的密钥来源已经抽象成接口，以后可以接入。

## English summary

Provider API keys are stored encrypted (AES-256-GCM, versioned `afsec:v1:` format). The 32-byte master key is `~/.agenthub/secret.key` (mode 0600), kept outside the database and its `VACUUM INTO` backups; if it is missing or wrong, saved keys read as empty and must be entered again. On macOS and Linux the data directory is 0700 and its files 0600, tightened on every start. This protects database files and backups that leave the machine without the key file; it does not protect against another process running as the same user. Pre-upgrade backups created by the Rust kernel (`history.db.schema-v<N>.bak`) have their legacy plaintext keys sealed at start (they rely on the same `secret.key`, and rolling back to a build without encryption requires re-entering keys), and stale upgrade-backup temp files older than 10 minutes are removed on start; if a backup is read-only or held open by another program, sealing logs a warning and retries on the next start (leaving that backup plaintext until then). The TypeScript upgrade backup (`history.db.pre-1.7.0.bak`) is always taken before encryption and stays plaintext for rollback; only its permissions are tightened. OS keychain storage is not implemented yet.
