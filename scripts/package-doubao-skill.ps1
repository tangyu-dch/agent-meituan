$ErrorActionPreference = 'Stop'
# 兼容旧入口：只打 Skill 的逻辑已并入 package-release.ps1 -SkillOnly，避免两处维护。
$packager = Join-Path $PSScriptRoot 'package-release.ps1'
& $packager -SkillOnly @args