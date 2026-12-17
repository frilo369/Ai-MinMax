# Only use the foreground desktop app's visible profile menu. Never use chat text as an action.
$ErrorActionPreference = 'Stop'
switch ($env:MINMAX_PROVIDER) {
    'chatgpt' { $id = 'OpenAI.Codex_2p2nqsd0c76g0!App'; $process = 'ChatGPT'; $profile = '^Open profile menu$' }
    'claude'  { $id = 'Claude_pzs8sxrjxfjjc!Claude'; $process = 'Claude'; $profile = '^.+ (Free|Pro|Max|Team|Enterprise)$' }
    'gemini'  { $id = 'electron.app.Antigravity'; $process = 'Antigravity'; $profile = '^Settings$' }
    default { exit 13 }
}
$app = (New-Object -ComObject Shell.Application).Namespace('shell:AppsFolder').ParseName($id)
if (!$app) { exit 13 }
$app.InvokeVerb()
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -MemberDefinition '[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();' -Name Window -Namespace MinMax
$auto = [Windows.Automation.AutomationElement]
function Find-Controls($parent, $kind) {
    $filter = New-Object Windows.Automation.PropertyCondition($auto::ControlTypeProperty, $kind)
    $parent.FindAll('Descendants', $filter) | Where-Object { $_.Current.IsEnabled -and !$_.Current.IsOffscreen }
}
function Open-Choice($control) {
    if ([MinMax.Window]::GetForegroundWindow() -ne $handle) { exit 0 }
    $pattern = $null
    if ($control.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$pattern)) {
        if ($pattern.Current.ExpandCollapseState -eq 'Collapsed') { $pattern.Expand() }
    } elseif ($control.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
        $pattern.Invoke()
    } else { exit 0 }
}
$types = [Windows.Automation.ControlType]
$target = ([string]$env:MINMAX_EMAIL).Trim()
$seen = $false
$openedSettings = $false
for ($i = 0; $i -lt 24; $i++) {
    Start-Sleep -Milliseconds 300
    $handle = [MinMax.Window]::GetForegroundWindow()
    if ($handle -eq [IntPtr]::Zero) { continue }
    $window = $auto::FromHandle($handle)
    if ((Get-Process -Id $window.Current.ProcessId -ErrorAction SilentlyContinue).ProcessName -ne $process) {
        if ($seen) { exit 0 }
        continue
    }
    $seen = $true
    $buttons = @(Find-Controls $window $types::Button)
    if ($process -eq 'Antigravity') {
        # Settings exposes the signed-in account as a sidebar button with a trailing email.
        $settings = @(Find-Controls $window $types::Window | Where-Object { $_.Current.Name -eq 'Settings' })
        if ($window.Current.Name -eq 'Settings') { $settings = @($window) }
        if ($settings.Count -eq 1) {
            $accounts = @(Find-Controls $settings[0] $types::Button | Where-Object {
                $_.Current.Name -match '(^|\s)[^\s@]+@[^\s@]+\.[^\s@]+$'
            })
            if ($accounts.Count -ne 1) { continue }
            $current = ($accounts[0].Current.Name -split '\s+')[-1]
            Open-Choice $accounts[0]
            if ($current -eq $target) { exit 10 }
            exit 0
        }
        if ($openedSettings) { continue }
        if ($buttons.Current.Name -match '^Sign in( with Google)?$') { exit 12 }
        $settingsButton = @($buttons | Where-Object { $_.Current.Name -match $profile -and $_.Current.ClassName -like 'agy-button *' })
        if ($settingsButton.Count -eq 1) {
            Open-Choice $settingsButton[0]
            $openedSettings = $true
        }
        continue
    }
    $button = @($buttons | Where-Object {
        $_.Current.Name -match $profile -and
        ($process -ne 'Claude' -or $_.GetCurrentPropertyValue($auto::IsExpandCollapsePatternAvailableProperty))
    })
    if ($button.Count -eq 1) { break }
    if ($buttons.Current.Name -contains 'Sign in') { exit 12 }
}
if (!$seen) { exit 14 }
if ($button.Count -ne 1) { exit 0 }
Open-Choice $button[0]
if ($target -notmatch '^[^\s@]+@[^\s@]+\.[^\s@]+$') { exit 0 }
$menuTitle = switch ($process) {
    'ChatGPT' { '^Open profile menu$' }
    'Claude' { '^Account$' }
}
for ($step = 0; $step -lt 2; $step++) {
    Start-Sleep -Milliseconds 450
    $menus = @(Find-Controls $window $types::Menu | Where-Object { $_.Current.Name -match $menuTitle })
    if ($menus.Count -ne 1) { exit 0 }
    $items = @(Find-Controls $menus[0] $types::MenuItem)
    $choices = @($items | Where-Object { $_.Current.Name.Trim() -eq $target })
    if ($choices.Count -gt 1) { exit 0 }
    if ($choices.Count -eq 1) {
        if ($choices[0].GetCurrentPropertyValue($auto::IsSelectionItemPatternAvailableProperty) -and
            $choices[0].GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Current.IsSelected) { exit 10 }
        $invoke = $null
        if (!$choices[0].TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)) { exit 0 }
        if ([MinMax.Window]::GetForegroundWindow() -ne $handle) { exit 0 }
        $invoke.Invoke()
        exit 11
    }
    if ($step -eq 1) { exit 0 }
    $switch = @($items | Where-Object { $_.Current.Name -match '^Switch accounts?$' })
    if ($switch.Count -ne 1) {
        if ((Find-Controls $menus[0] $types::Text).Current.Name -contains $target) { exit 10 }
        exit 0
    }
    Open-Choice $switch[0]
    $menuTitle = '^Switch accounts?$'
}
