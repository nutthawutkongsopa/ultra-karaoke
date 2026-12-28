; Windows installer (Inno Setup 6.7+), built by the CI `installer` job:
;   iscc /DAppVersion=0.14.0 /DFiles=<folder with what the zip holds> packaging\setup.iss
; Asks "all users / only me", is listed in Settings > Apps, and is also what src/update.rs runs to update.
#ifndef AppVersion
  #error pass /DAppVersion
#endif
#ifndef Files
  #error pass /DFiles
#endif
#define Name "Ultra Karaoke"
#define Url "https://github.com/nutthawutkongsopa/ultra-karaoke"

[Setup]
; never change AppId: updates and the uninstaller find the installed copy by it
AppId=UltraKaraokeSetup
AppName={#Name}
AppVersion={#AppVersion}
AppVerName={#Name}
AppPublisher=Nutthawut Kongsopa
AppPublisherURL={#Url}
AppSupportURL={#Url}
VersionInfoVersion={#AppVersion}
DefaultDirName={autopf}\{#Name}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=6.1sp1
ChangesEnvironment=yes
; the uninstaller offers to delete the settings of the user who runs it
UsedUserAreasWarning=no
; running programs are moved aside instead (MoveAside): Utils may hold unsaved work
CloseApplications=no
WizardStyle=modern
SetupIconFile=windows\ultra-karaoke.ico
UninstallDisplayIcon={app}\ultra-karaoke.ico
UninstallDisplayName={#Name}
Compression=lzma2
SolidCompression=yes
OutputDir=.
OutputBaseFilename=ultra-karaoke-setup-x86_64

[Languages]
Name: "th"; MessagesFile: "compiler:Languages\Thai.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
th.Running=กรุณาบันทึกงานและปิด Ultra Karaoke, Utils และ Video ก่อน แล้วกดลองใหม่
en.Running=Save your work and close Ultra Karaoke, Utils and Video, then retry.
th.Purge=ลบการตั้งค่า รายชื่อเพลง โปรไฟล์มิกเซอร์ และแคช YouTube ของคุณด้วยหรือไม่%n%nไฟล์เพลง SoundFont และรายการเล่นจะไม่ถูกลบ
en.Purge=Also delete your settings, song list, mixer profiles and YouTube cache?%n%nSong files, SoundFonts and playlists are not deleted.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Files}\*"; Excludes: "libmpv-2.dll,yt-dlp.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Files}\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion; MinVersion: 10.0
Source: "{#Files}\yt-dlp.exe"; DestDir: "{app}"; Flags: ignoreversion; MinVersion: 10.0
; Windows 7 and 8: builds that run there, and the C runtime Windows 10 brings itself
Source: "{#Files}\win7\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion; OnlyBelowVersion: 10.0
Source: "{#Files}\win7\yt-dlp.exe"; DestDir: "{app}"; Flags: ignoreversion; OnlyBelowVersion: 10.0
; kept when there: in use while the player runs, and any version does
Source: "{#Files}\win7\*"; Excludes: "libmpv-2.dll,yt-dlp.exe"; DestDir: "{app}"; Flags: onlyifdoesntexist; OnlyBelowVersion: 10.0

[INI]
; src/update.rs reads this to update in the same mode
Filename: "{app}\setup.ini"; Section: "setup"; Key: "mode"; String: "{code:Mode}"

[Icons]
Name: "{autoprograms}\Ultra Karaoke"; Filename: "{app}\ultra-karaoke.exe"; IconFilename: "{app}\ultra-karaoke.ico"
Name: "{autoprograms}\Ultra Karaoke Utils"; Filename: "{app}\ultra-karaoke-utils.exe"; IconFilename: "{app}\ultra-karaoke-utils.ico"
Name: "{autoprograms}\Ultra Karaoke Video"; Filename: "{app}\ultra-karaoke-video.exe"; IconFilename: "{app}\ultra-karaoke-video.ico"
Name: "{autodesktop}\Ultra Karaoke"; Filename: "{app}\ultra-karaoke.exe"; IconFilename: "{app}\ultra-karaoke.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\ultra-karaoke.exe"; Description: "{cm:LaunchProgram,Ultra Karaoke}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[InstallDelete]
; an install made by the old install.ps1 in the same folder becomes this one
Type: files; Name: "{app}\uninstall.ps1"

[UninstallDelete]
Type: files; Name: "{app}\setup.ini"
Type: filesandordirs; Name: "{app}\.ultra-karaoke-update"
; a folder that was there before the setup is not removed by itself
Type: dirifempty; Name: "{app}"

[Code]
const
  OldKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\UltraKaraoke';

var
  Installed: Boolean;

function Mode(Param: String): String;
begin
  if IsAdminInstallMode then Result := 'allusers' else Result := 'currentuser';
end;

{ --- running programs: an exe in use cannot be overwritten or deleted, but it can be moved aside --- }

{ the same folder src/update.rs uses and empties when the player starts }
function Aside: String;
begin
  Result := ExpandConstant('{app}\.ultra-karaoke-update');
end;

function InUse(Path: String): Boolean;
var
  F: TFileStream;
begin
  Result := False;
  if FileExists(Path) then
    try
      F := TFileStream.Create(Path, fmOpenReadWrite or fmShareExclusive);
      F.Free;
    except
      Result := True;
    end;
end;

procedure MoveAside(Name: String);
var
  Path, Old: String;
begin
  Path := ExpandConstant('{app}\') + Name;
  if not InUse(Path) then exit;
  ForceDirectories(Aside);
  Old := Aside + '\' + Name;
  if RenameFile(Path, Old) then begin
    Log('Moved aside: ' + Path);
    if IsAdminInstallMode then
      try
        RestartReplace(Old, '');  { the player may not delete it from Program Files }
      except
        Log(GetExceptionMessage);
      end;
  end;
end;

procedure PutBack(Name: String);
var
  Path: String;
begin
  Path := ExpandConstant('{app}\') + Name;
  if FileExists(Aside + '\' + Name) and not FileExists(Path) then
    RenameFile(Aside + '\' + Name, Path);
end;

{ --- PATH, so `ultra-karaoke` works in a terminal --- }

function EnvKey: String;
begin
  if IsAdminInstallMode then
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  else
    Result := 'Environment';
end;

procedure SetPath(Add: Boolean);
var
  Path, Rest, Part, Dir: String;
  P: Integer;
  Found: Boolean;
begin
  Dir := ExpandConstant('{app}');
  if not RegQueryStringValue(HKA, EnvKey, 'Path', Path) then begin
    if RegValueExists(HKA, EnvKey, 'Path') then exit;  { unreadable: leave it alone }
    Path := '';
  end;
  Rest := '';
  Found := False;
  while Path <> '' do begin
    P := Pos(';', Path);
    if P = 0 then P := Length(Path) + 1;
    Part := Copy(Path, 1, P - 1);
    Delete(Path, 1, P);
    if CompareText(RemoveBackslash(Part), Dir) = 0 then
      Found := True
    else if Part <> '' then begin
      if Rest <> '' then Rest := Rest + ';';
      Rest := Rest + Part;
    end;
  end;
  if Found = Add then exit;
  if Add then begin
    if Rest <> '' then Rest := Rest + ';';
    Rest := Rest + Dir;
  end;
  RegWriteExpandStringValue(HKA, EnvKey, 'Path', Rest);
end;

{ --- install --- }

procedure CurStepChanged(CurStep: TSetupStep);
var
  OldDir: String;
begin
  if CurStep = ssInstall then begin
    DelTree(Aside, True, True, True);
    MoveAside('ultra-karaoke.exe');
    MoveAside('ultra-karaoke-utils.exe');
    MoveAside('ultra-karaoke-video.exe');
    MoveAside('DirectML.dll');
    MoveAside('ffmpeg.exe');
    MoveAside('yt-dlp.exe');
    MoveAside('libmpv-2.dll');
    MoveAside('vulkan-1.dll');
    MoveAside('vcruntime140.dll');
    MoveAside('vcruntime140_1.dll');
    MoveAside('msvcp140.dll');
    MoveAside('msvcp140_1.dll');
  end else if CurStep = ssPostInstall then begin
    Installed := True;
    SetPath(True);
    if RegQueryStringValue(HKCU, OldKey, 'InstallLocation', OldDir) and (CompareText(OldDir, ExpandConstant('{app}')) = 0) then
      RegDeleteKeyIncludingSubkeys(HKCU, OldKey);
  end;
end;

procedure DeinitializeSetup;
begin
  if Installed then exit;
  try
    PutBack('ultra-karaoke.exe');
    PutBack('ultra-karaoke-utils.exe');
    PutBack('ultra-karaoke-video.exe');
    PutBack('DirectML.dll');
    PutBack('ffmpeg.exe');
    PutBack('yt-dlp.exe');
    PutBack('libmpv-2.dll');
    PutBack('vulkan-1.dll');
    PutBack('vcruntime140.dll');
    PutBack('vcruntime140_1.dll');
    PutBack('msvcp140.dll');
    PutBack('msvcp140_1.dll');
  except
    { cancelled before a folder was chosen: nothing was moved }
  end;
end;

{ --- uninstall --- }

function InitializeUninstall: Boolean;
var
  Dir: String;
begin
  Dir := ExpandConstant('{app}\');
  Result := True;
  while InUse(Dir + 'ultra-karaoke.exe') or InUse(Dir + 'ultra-karaoke-utils.exe') or InUse(Dir + 'ultra-karaoke-video.exe') do
    if SuppressibleMsgBox(CustomMessage('Running'), mbError, MB_RETRYCANCEL, IDCANCEL) <> IDRETRY then begin
      Result := False;
      exit;
    end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
begin
  if CurUninstallStep <> usPostUninstall then exit;
  SetPath(False);
  Data := ExpandConstant('{userappdata}\ultra-karaoke');
  if FileExists(Data + '\library.db') and (SuppressibleMsgBox(CustomMessage('Purge'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES) then begin
    { the folder can also hold the user's own Songs, SoundFont and PlayLists }
    DeleteFile(Data + '\library.db');
    DelTree(Data + '\icons', True, True, True);
    RemoveDir(Data);
    DelTree(ExpandConstant('{localappdata}\ultra-karaoke\youtube'), True, True, True);
    RemoveDir(ExpandConstant('{localappdata}\ultra-karaoke'));
  end;
end;
