load("//tools/buck2:pool_execution.bzl", "PRIORITY", "pool_properties")

def _executor(ctx):
    return [
        DefaultInfo(),
        ExecutionPlatformRegistrationInfo(platforms = [ExecutionPlatformInfo(
            label = ctx.label.raw_target(),
            configuration = ConfigurationInfo(constraints = {}, values = {}),
            executor_config = CommandExecutorConfig(
                local_enabled = False,
                remote_enabled = True,
                priority = PRIORITY,
                remote_execution_properties = pool_properties(4, 4194304),
                remote_execution_use_case = "hirsel",
                remote_output_paths = "output_paths",
            ),
        )]),
    ]

preparation_executor = rule(impl = _executor, attrs = {})

def _prepare(ctx):
    out = ctx.actions.declare_output("prepared", dir = True)
    ctx.actions.run(
        cmd_args(
            "/usr/bin/python3",
            ctx.attrs.script,
            ctx.attrs.source,
            ctx.attrs.registry,
            ctx.attrs.rust,
            ctx.attrs.request,
            out.as_output(),
            ctx.attrs.tools,
        ),
        category = "prepare_checkout",
    )
    return [DefaultInfo(default_output = out)]

prepare_checkout = rule(impl = _prepare, attrs = {
    "request": attrs.source(),
    "source": attrs.source(),
    "registry": attrs.source(),
    "rust": attrs.source(),
    "script": attrs.source(),
    "tools": attrs.list(attrs.source()),
})
