#requires -Version 7.2
param([switch]$SelfCheck)
Set-StrictMode -Version Latest
$ErrorActionPreference='Stop'
Add-Type -AssemblyName PresentationFramework,PresentationCore,WindowsBase
# The window never requests secrets from a browser, a command line or the clipboard.
# PasswordBox handles a user's own paste. Only the six targets below are supported.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Security;
using System.Security.Cryptography;

public static class RevaPersonalVault {
    private static readonly string[] names = { "GROQ_API_KEY", "GEMINI_API_KEY", "DEEPSEEK_API_KEY", "FISH_AUDIO_API_KEY", "OPENROUTER_FREE_API_KEY", "OPENROUTER_PAID_API_KEY" };
    private const string Prefix="Reva/vault/";
    [StructLayout(LayoutKind.Sequential)]
    struct Credential {
        public uint Flags, Type;
        public IntPtr Target, Comment;
        public System.Runtime.InteropServices.ComTypes.FILETIME Updated;
        public uint Size;
        public IntPtr Data;
        public uint Persist, AttributeCount;
        public IntPtr Attributes, Alias, User;
    }
    [DllImport("advapi32.dll", EntryPoint="CredWriteW", ExactSpelling=true, SetLastError=true)]
    static extern bool Write(ref Credential value, uint flags);
    [DllImport("advapi32.dll", EntryPoint="CredReadW", ExactSpelling=true, CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool Read(string target, uint type, uint flags, out IntPtr p);
    [DllImport("advapi32.dll",EntryPoint="CredFree",ExactSpelling=true)]
    static extern void Free(IntPtr p);
    [DllImport("advapi32.dll", EntryPoint="CredDeleteW", ExactSpelling=true, CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool ClearSample(string target,uint type,uint flags);
    static bool ExistsCore(string target) {
        IntPtr p;
        if(!Read(target,1,0,out p)){
            if(Marshal.GetLastWin32Error()==1168) return false;
            throw new InvalidOperationException();
        }
        Free(p); return true;
    }
    public static bool Exists(int i){return ExistsCore(Prefix+names[i]);}
    public static bool Valid(SecureString value) {
        if(value==null || value.Length<12 || value.Length>2048)return false;
        IntPtr p=Marshal.SecureStringToGlobalAllocUnicode(value);
        try {
            for(int n=0;n<value.Length;n++){
                int c=(ushort)Marshal.ReadInt16(p,2*n);
                if(c<33 || c>126 || c==34 || c==39 || c==123 || c==125)return false;
            }
            return true;
        } finally { Marshal.ZeroFreeGlobalAllocUnicode(p); }
    }
    public static void Save(int i,SecureString value,bool replacing) {
        if(!Valid(value))throw new ArgumentException();
        string target=Prefix+names[i];
        if(ExistsCore(target)!=replacing)throw new InvalidOperationException();
        WriteAndCheck(target,value);
    }
    static void WriteAndCheck(string target, SecureString value) {
        IntPtr p=Marshal.SecureStringToGlobalAllocUnicode(value);
        IntPtr name=IntPtr.Zero;
        byte[] data=new byte[value.Length];
        GCHandle pin=default;
        try{
            name=Marshal.StringToHGlobalUni(target);
            pin=GCHandle.Alloc(data,GCHandleType.Pinned);
            for(int n=0;n<data.Length;n++)data[n]=checked((byte)Marshal.ReadInt16(p,2*n));
            var c=new Credential{Type=1,Target=name,Size=(uint)data.Length,Data=pin.AddrOfPinnedObject(),Persist=2};
            if(!Write(ref c,0)) throw new InvalidOperationException();
            if(!Read(target,1,0,out var result))throw new InvalidOperationException();
            try{
                var actual=Marshal.PtrToStructure<Credential>(result);
                if(actual.Size!=data.Length || actual.Data==IntPtr.Zero)throw new InvalidOperationException();
                int diff=0;
                for(int n=0;n<data.Length;n++)diff|=data[n]^Marshal.ReadByte(actual.Data,n);
                if(diff!=0)throw new InvalidOperationException();
            }finally{Free(result);}
        }finally{
            CryptographicOperations.ZeroMemory(data);
            if(pin.IsAllocated)pin.Free();
            Marshal.ZeroFreeGlobalAllocUnicode(p);
            if(name!=IntPtr.Zero)Marshal.FreeHGlobal(name);
        }
    }
    // No production target can be selected for this isolated, short-lived sample.
    public static void SelfCheck(){
        string target=Prefix+"TEST_"+Guid.NewGuid().ToString("N");
        if(ExistsCore(target))throw new InvalidOperationException();
        using var s=new SecureString();
        if(Valid(s))throw new InvalidOperationException();
        foreach(char c in Guid.NewGuid().ToString("N"))s.AppendChar(c);
        if(!Valid(s))throw new InvalidOperationException();
        try{
            WriteAndCheck(target,s);
            if(!ExistsCore(target))throw new InvalidOperationException();
            s.AppendChar('a');WriteAndCheck(target,s);
            s.AppendChar(' ');if(Valid(s))throw new InvalidOperationException();
        }finally{
            if(ExistsCore(target)&&!ClearSample(target,1,0))throw new InvalidOperationException();
        }
        if(ExistsCore(target))throw new InvalidOperationException();
    }
}
'@
$layout=@'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
 xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" Title="REVA · Kunci API"
 Width="620" Height="888" MinWidth="495" MinHeight="360" WindowStartupLocation="CenterScreen" ShowActivated="False"
 FontFamily="Segoe UI" Background="#F3F6F7" Foreground="#122D30" UseLayoutRounding="True">
 <Window.Resources>
  <Style TargetType="Button">
   <Setter Property="Padding" Value="18,7"/><Setter Property="Cursor" Value="Hand"/>
   <Setter Property="FontSize" Value="13"/><Setter Property="FontWeight" Value="SemiBold"/>
   <Setter Property="Background" Value="#11685E"/><Setter Property="Foreground" Value="White"/>
   <Setter Property="Template">
    <Setter.Value><ControlTemplate TargetType="Button">
     <Border x:Name="bg" Background="{TemplateBinding Background}" CornerRadius="7" Padding="{TemplateBinding Padding}">
      <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
     </Border>
     <ControlTemplate.Triggers>
      <Trigger Property="IsMouseOver" Value="True"><Setter TargetName="bg" Property="Background" Value="#0A5148"/></Trigger>
      <Trigger Property="IsKeyboardFocused" Value="True"><Setter TargetName="bg" Property="BorderBrush" Value="#D58A18"/><Setter TargetName="bg" Property="BorderThickness" Value="2"/></Trigger>
      <Trigger Property="IsEnabled" Value="False"><Setter TargetName="bg" Property="Background" Value="#DCE5E5"/><Setter Property="Foreground" Value="#4A6567"/></Trigger>
     </ControlTemplate.Triggers>
    </ControlTemplate></Setter.Value>
   </Setter>
  </Style>
 </Window.Resources>
 <ScrollViewer VerticalScrollBarVisibility="Auto" HorizontalScrollBarVisibility="Disabled">
  <StackPanel Margin="26,20,26,20">
   <TextBlock Text="REVA    /    PENGATURAN PRIBADI" FontSize="11" Foreground="#146356" FontWeight="Bold"/>
   <TextBlock Text="Kunci API" FontSize="26" FontWeight="SemiBold" Margin="0,3,0,4"/>
   <TextBlock Text="Tempel kunci dari penyedia yang kamu punya. Simpan satu per satu. Kamu boleh mengosongkan kolom lainnya." TextWrapping="Wrap" FontSize="13.5" LineHeight="19" Foreground="#475F63"/>
   <StackPanel x:Name="Keys" Margin="0,5,0,10"/>
   <TextBlock Text="Tersimpan di pengelola kredensial akun Windows ini. Menyimpan tidak menghubungi penyedia dan tidak memakai saldo. Isi clipboard tetap ada." TextWrapping="Wrap" FontSize="12.5" LineHeight="18" Foreground="#415E61"/>
   <TextBlock Text="Kunci belum diuji ke penyedia. Tutup jendela untuk membuang isian yang belum disimpan." Margin="0,7,0,0" TextWrapping="Wrap" FontSize="12.5" Foreground="#415E61"/>
  </StackPanel>
 </ScrollViewer>
</Window>
'@
$window = [Windows.Markup.XamlReader]::Parse($layout)
$hostPanel=$window.FindName('Keys')
$providers=@(
  @('Groq','Perintah suara dan transkrip rapat'),
  @('Google Gemini','Kunci Gemini dari Google AI Studio'),
  @('DeepSeek','Percakapan Flash menggunakan saldo DeepSeek'),
  @('Fish Audio','Suara langsung melalui S3 Pro Free'),
  @('OpenRouter gratis','Khusus Fish S3 Pro Free jika kuota langsung habis'),
  @('OpenRouter berbayar','Cadangan Fish dan DeepSeek setelah konfirmasi biaya')
)
$cardXaml=@'
<Border xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" Background="White" CornerRadius="10" BorderBrush="#D8E3E3" BorderThickness="1" Padding="14,9,14,11" Margin="0,8,0,0">
 <StackPanel>
  <DockPanel>
   <TextBlock x:Name="Status" DockPanel.Dock="Right" Foreground="#637477" FontSize="12" VerticalAlignment="Center"/>
   <TextBlock x:Name="Title" FontSize="15" FontWeight="SemiBold"/>
  </DockPanel>
  <TextBlock x:Name="Hint" FontSize="12" Foreground="#627475" Margin="0,0,0,6"/>
  <DockPanel>
   <Button x:Name="Save" Content="Simpan" DockPanel.Dock="Right" IsEnabled="False" Margin="9,0,0,0"/>
   <PasswordBox x:Name="Key" VerticalContentAlignment="Center" Padding="8,4" FontSize="14" Background="#FAFCFD" BorderBrush="#BCCED1" BorderThickness="1" MinHeight="33"/>
  </DockPanel>
 </StackPanel>
</Border>
'@
$fields=[Collections.Generic.List[object]]::new()
for($i=0;$i -lt $providers.Count;$i++){
  $card=[Windows.Markup.XamlReader]::Parse($cardXaml)
  $title=$providers[$i][0]
  $card.FindName('Title').Text=$title
  $card.FindName('Hint').Text=$providers[$i][1]
  $box=$card.FindName('Key')
  $status=$card.FindName('Status')
  $save=$card.FindName('Save')
  $fields.Add($box)
  [Windows.Automation.AutomationProperties]::SetName($box,"Kunci API $title")
  [Windows.Automation.AutomationProperties]::SetName($save,"Simpan kunci $title")
  try{
    if(!$SelfCheck -and [RevaPersonalVault]::Exists($i)){$status.Text='Tersimpan';$status.Foreground='#15664A';$save.Content='Ganti'}
    else{$status.Text='Belum disimpan'}
  }catch{$status.Text='Status belum diketahui'}
  $box.Add_PasswordChanged({$s=$box.SecurePassword;try{$save.IsEnabled=$s.Length -gt 0}finally{$s.Dispose()}}.GetNewClosure())
  $save.Add_Click({
    $s=$box.SecurePassword
    try{
      if(![RevaPersonalVault]::Valid($s)){
        [void][Windows.MessageBox]::Show($window,'Tempel hanya nilai kunci, tanpa spasi, tanda kutip, atau isi berkas JSON.',"Periksa kunci $title",'OK','Warning')
        return
      }
      $replace=[RevaPersonalVault]::Exists($i)
      $action=if($replace){'Ganti kunci yang sudah tersimpan untuk'}else{'Simpan kunci untuk'}
      if([Windows.MessageBox]::Show($window,"$action $title di akun Windows ini?","REVA · $title",'YesNo','Question','No') -ne 'Yes'){return}
      [RevaPersonalVault]::Save($i,$s,$replace)
      $box.Clear()
      $status.Text='Tersimpan di Windows'
      $status.Foreground='#15664A'
      $save.Content='Ganti'
    } catch {
      $status.Text='Belum terverifikasi'
      $status.Foreground='#AC4119'
      [void][Windows.MessageBox]::Show($window,'Windows belum dapat mengonfirmasi penyimpanan. Periksa kembali sebelum mencoba lagi.','REVA','OK','Warning')
    } finally {$s.Dispose()}
  }.GetNewClosure())
  [void]$hostPanel.Children.Add($card)
}
$window.Add_Closed({foreach($box in $fields){$box.Clear()}})
if($SelfCheck){
  [RevaPersonalVault]::SelfCheck()
  foreach($box in $fields){
     $button=$box.Parent.Children[0]
     if($button.IsEnabled){throw 'empty input'}
     $box.Password='only-for-ui-check'
     if(!$button.IsEnabled){throw 'input binding'}
     $box.Clear()
     if($button.IsEnabled){throw 'clear binding'}
  }
  if($fields.Count -ne 6){throw 'fields'}
  $window.Measure([Windows.Size]::new(620,888))
  $window.Arrange([Windows.Rect]::new(0,0,620,888))
  $window.UpdateLayout()
  $card=$window.Content
  $card.Measure([Windows.Size]::new(604,848))
  $card.Arrange([Windows.Rect]::new(0,0,604,848))
  $card.UpdateLayout()
  $bitmap=[Windows.Media.Imaging.RenderTargetBitmap]::new(604,848,96,96,[Windows.Media.PixelFormats]::Pbgra32)
  $bitmap.Render($card)
  $png=[Windows.Media.Imaging.PngBitmapEncoder]::new()
  $png.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($bitmap))
  $output=[IO.File]::Create("$PSScriptRoot\Contoh.png")
  try{$png.Save($output)}finally{$output.Dispose()}
  $window.Close()
  'OK: six masked inputs, enable and clear, temporary credential roundtrip, replacement and cleanup.'
  return
}
[void]$window.ShowDialog()