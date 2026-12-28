# 定时任务：到点替你说一句话，不替你点头

你先写好一句话，定好时间。到点以后，应用把这句话发到你选的那段对话里，由主控来处理。你亲自点头之前，应用只会调用它能强制只读的东西。

适合每天或每周都要问一遍的事，比如：“汇总昨天的进展，列出今天先处理的三件事。”

本 fork 新增，请从源码构建。

## 先看清楚这三件事

- **不会自己开工。** 要成员动手的事，到点只会先出一份方案，停在那里等你确认。你没有亲自确认，就不派成员、不合入、不写回你的文件夹。定时任务不能替你确认方案，也不能绕过这一步；发出去以后你再关掉「先给我看方案」，这一份仍然要你确认。
- **到点会用到模型，可能花钱。** 主控读这句话、回答或写方案，都可能要调用模型。这发生在你确认方案之前，到点时不会再问你。所以新建时必须先勾选确认费用，没有勾就不能保存。可能不止一次：第一份方案看不懂会再要一次，对话很长时还会整理一次记忆。写方案的也可能是「设置 → 模型调度」选中的别的模型，不一定是主控。成员干活的费用，要等你确认方案以后才会产生。
- **简单的话会直接回答，或者等你点开始。** 看主控是谁：
  - 在线模型：直接回答。应用没有给它任何工具，它改不了东西。
  - Claude Code：直接回答。应用只给它看文件、找文件、搜内容这三样工具，不给它改文件、跑命令和外接工具（MCP）。
  - 其他本机编程工具（Codex、Gemini 等）：应用没法保证它只读，所以到点**不会调用它**，在对话里留一张「没有自动开始」的卡。你点「现在开始」，这句话才交给它，和你那一刻自己发的一样；不想要就点「不用了」。

## 新建一个

1. 打开要用的那段对话。确认输入框的更多选项里，「先给我看方案」是开着的。关着就不能新建。
2. 点对话顶部右侧的「定时任务」（日历加时钟的图标），再点「新建定时任务」。
3. 填名字，最多 40 个字。
4. 填「到点发到对话里的话」，最多 2000 个字。
5. 选时间。
6. 选错过了怎么办：「不补，等下一次」，或者「只补最近一次」。
7. 看清费用说明，勾选确认，点「新建并启用」。

### 可以选的时间

| 选项 | 说明 |
| --- | --- |
| 每天 | 选一个钟点 |
| 周一到周五 | 选一个钟点；不看节假日和调休 |
| 每周几 | 选一天或几天，再选一个钟点 |
| 每几小时 | 每 1、2、3、4、6、8 或 12 小时一次，从 0 点算起；可以选整点后第几分钟 |

最密是每小时一次。没有“只运行一次”，也没有按月。时间按这台电脑的时钟和时区。夏令时把钟拨快、跳过了那个钟点时，会顺延；拨慢、同一个钟点出现两次时，只算第一次。

### 这些话不能用

- “确认方案”这类批准的话。
- 以“修改意见：”开头的话。
- @ 某个成员。派给谁会写在方案里，由你确认。
- 压缩记忆的命令 `/compact`。
- 点名一个这个项目还没启用的技能。

保存时查一次，每次发出前再查一次。

## 到点以后

- **不是整点发出。** 每个任务有自己固定的一小段延迟，最多 3 分钟，免得都挤在一起。应用每 30 秒看一次有没有到点的。列表里会写“到点后约几分钟内发出”。
- **对话里认得出来。** 这样发出的消息和方案都标着「定时发起 · 任务名」。
- **对话正忙就跳过，不排队。** 主控还在处理、成员还在干活、有方案在等你确认、有“没有自动开始”的卡在等你，或者你刚发的话还没得到回答，这一次就不发，也不会事后补。
- **一份没处理的方案，或一张没处理的卡，会一直挡着后面的。** 方案要确认、修改或取消，卡要点「现在开始」或「不用了」。处理完，等手上的事做完，之后到点的才会发。
- **几个任务同时到点，一个一个来。** 不同对话的互不影响。同一段对话里，先发出的那个还没做完，后面的就跳过。
- **同一个时间点不会发两次。** 发出以后应用被关掉，也不会重发，只会记下来。

## 错过了怎么办

应用没有运行，或者电脑在睡眠，到点就不会发。在 Windows 和 Linux 上，关掉应用的窗口就是退出应用。

- 选「不补，等下一次」（默认）：只记一笔错过了。
- 选「只补最近一次」：回来以后补最近的一次，更早的不补。你可以定最多晚多少分钟，1 到 720，默认 60；再晚就不补了。补的时候，上面那些检查照样要过。
- 电脑醒来以后，会先等 2 分钟再看有没有要发、要补的。
- 只晚了 2 分半以内，仍然算准时，不算错过。

## 怎么知道成没成

「定时任务」按钮上的数字，是当前这段对话里你还没看过的、没做成的次数。没有系统通知，也不会提醒你别的对话里的情况。

点任务上的「运行记录」，每一次会写明是下面哪一种。没成的会写原因和怎么办：

| 结果 | 意思 |
| --- | --- |
| 已发送 | 话已经发到对话里了；不代表方案已经确认，也不代表事情做完了 |
| 已发送，没做成 | 话发出去了，但主控没能回答或写出方案；不会自动重发 |
| 跳过了 | 当时不满足条件，比如对话正忙 |
| 没发出去 | 发送时出错 |

因为同一个原因连着跳过，会合成一条，写明共几次。每个任务只留最近 100 条记录，更早的自动删掉。

## 停下、修改、删除

- **停用**：之后到点不再发，可以随时再启用。已经发出的那一次不受影响；它出的方案不想要，在方案卡上点「取消」。
- **编辑**：改了那句话或时间，要重新确认费用。只改名字或错过的办法，不用。
- **立即运行**：现在就发一次。检查和“正忙就跳过”都一样，停用着的任务也能点。不影响下一次的时间。
- **删除**：任务和它的运行记录都会删掉，不能恢复。已经发到对话里的消息和方案还在。删除整段对话，它的定时任务也一起删除。

## 数量限制

- 每段对话最多 5 个任务，停用的也算。
- 全部对话合计，最多同时启用 20 个。

## 常见问题

**能不能让它到点自动确认方案？**
不能，也没有这样的开关。

**为什么一直显示“到点会跳过”？**
看任务上的说明。通常是三种情况：有方案或“没有自动开始”的卡在等你；「先给我看方案」关着；或者需要重新确认费用。换过主控、改过内容或时间都要重新确认。重新确认之前，到点都会跳过，不会花钱。

**我以前建的任务，为什么要重新确认费用？**
以前的说明写“每次运行都会调用一次主控”，这不准：可能不止一次，也可能是别的模型。按那句话勾的同意不再算数。任务还在，也还启用着，但在你看过新的说明、点「重新确认费用」之前不会运行。

**为什么到点了却没有自动开始？**
主控是应用没法保证只读的工具，所以要等你亲自点。点卡上的「现在开始」就行；这一点只算这一句、这一次，下次到点还会再留一张卡，它出的方案也照样等你确认。想让它到点自动回答，把这段对话的主控换成 Claude Code 或在线模型。

**怎样让它不再花钱？**
停用或删除任务。跳过的那几次没有发出去，不会调用模型。

**成员或主控能自己建定时任务吗？**
应用没有给它们这样的工具，只有你能在界面上新建和修改。

**我不在的时候，会把什么发给服务商？**
和你自己发消息一样：这句话，加上主控回答时要用到的对话和项目内容。更多边界见 [威胁模型](./THREAT-MODEL.md#定时任务)。

## English

A scheduled task posts a sentence you wrote into a conversation at the times you choose. The supervisor then handles it. Until you say yes in person, the app calls only what it can hold to reading. New in this fork; build from source.

- **It never starts work by itself.** Anything that needs a worker stops as a plan until you approve it. A scheduled task cannot approve a plan or get round the approval, even if you switch plan approval off after it was posted.
- **It does use models, and that may cost money.** Answering or planning happens before you approve anything, and you are not asked again at run time. That is why you must accept the cost when you create a task. It may be more than one call, and planning may use another model picked by the routing settings. An agreement given to the earlier wording (“one call per run”) no longer counts; such a task runs again once you have confirmed the cost anew. Workers cost nothing until you approve the plan.
- **Simple questions are answered directly, or wait for you.** An online model answers without any tools. Claude Code answers with three tools that only read files. The app cannot hold any other local CLI to reading, so it does not call it: a card in the conversation waits until you click “现在开始” (start now), and the sentence then runs as if you had just sent it.
- **Times:** daily, Monday to Friday, chosen weekdays, or every 1, 2, 3, 4, 6, 8 or 12 hours, on this computer's clock. Each task goes out within a few minutes of its time. No holidays, no one-off runs.
- **Skipped, not queued:** if the conversation is busy, or a plan or a sentence that was not started is waiting for you, that run is skipped. Either blocks later runs until you deal with it.
- **Missed runs:** nothing is sent while the app is closed or the computer sleeps. By default missed runs are only noted. You can choose to make up the latest one, at most 1 to 720 minutes late.
- **Results:** the button shows how many unsuccessful runs you have not looked at in the current conversation. There are no system notifications. Each task keeps its last 100 records.
- **Stop:** disable or delete the task. Deleting also removes its records; messages and plans already posted stay.
- **Limits:** 5 tasks per conversation, 20 enabled in total.
