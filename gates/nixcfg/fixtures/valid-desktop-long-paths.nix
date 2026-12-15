# 1024-byte quoted guest paths (multi-byte UTF-8, embedded quotes and spaces).
{ ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop = {
    enable = true;
    background.image = "/lib/wall/\"quoted\" dir/café über/seg000/seg001/seg002/seg003/seg004/seg005/seg006/seg007/seg008/seg009/seg010/seg011/seg012/seg013/seg014/seg015/seg016/seg017/seg018/seg019/seg020/seg021/seg022/seg023/seg024/seg025/seg026/seg027/seg028/seg029/seg030/seg031/seg032/seg033/seg034/seg035/seg036/seg037/seg038/seg039/seg040/seg041/seg042/seg043/seg044/seg045/seg046/seg047/seg048/seg049/seg050/seg051/seg052/seg053/seg054/seg055/seg056/seg057/seg058/seg059/seg060/seg061/seg062/seg063/seg064/seg065/seg066/seg067/seg068/seg069/seg070/seg071/seg072/seg073/seg074/seg075/seg076/seg077/seg078/seg079/seg080/seg081/seg082/seg083/seg084/seg085/seg086/seg087/seg088/seg089/seg090/seg091/seg092/seg093/seg094/seg095/seg096/seg097/seg098/seg099/seg100/seg101/seg102/seg103/seg104/seg105/seg106/seg107/seg108/seg109/seg110/seg111/seg112/seg113/seg114/seg115/seg116/seg117/seg118/seg119/seg120/seg121/seg122/seg123/seg124/seg125/seg126/seg127/seg128/seg129/seg130/seg131/seg132/seg133/seg134/seg135/seg136/seg137/seg138/seg139/seg140/xx";
    shell.font = {
      source = "plan9";
      path = "/lib/wall/\"quoted\" dir/café über/seg000/seg001/seg002/seg003/seg004/seg005/seg006/seg007/seg008/seg009/seg010/seg011/seg012/seg013/seg014/seg015/seg016/seg017/seg018/seg019/seg020/seg021/seg022/seg023/seg024/seg025/seg026/seg027/seg028/seg029/seg030/seg031/seg032/seg033/seg034/seg035/seg036/seg037/seg038/seg039/seg040/seg041/seg042/seg043/seg044/seg045/seg046/seg047/seg048/seg049/seg050/seg051/seg052/seg053/seg054/seg055/seg056/seg057/seg058/seg059/seg060/seg061/seg062/seg063/seg064/seg065/seg066/seg067/seg068/seg069/seg070/seg071/seg072/seg073/seg074/seg075/seg076/seg077/seg078/seg079/seg080/seg081/seg082/seg083/seg084/seg085/seg086/seg087/seg088/seg089/seg090/seg091/seg092/seg093/seg094/seg095/seg096/seg097/seg098/seg099/seg100/seg101/seg102/seg103/seg104/seg105/seg106/seg107/seg108/seg109/seg110/seg111/seg112/seg113/seg114/seg115/seg116/seg117/seg118/seg119/seg120/seg121/seg122/seg123/seg124/seg125/seg126/seg127/seg128/seg129/seg130/seg131/seg132/seg133/seg134/seg135/seg136/seg137/seg138/seg139/xxxx.font";
    };
  };

  system.stateVersion = "2026.12";
}
