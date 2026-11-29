# Azure with `az`

One machine in one dedicated resource group (the cleanup boundary). Proven with
`az` 2.90.0 (`Standard_B1ls` in `norwayeast`, SSH login, deleted). `(ran)` marks
a verified command; `UNVERIFIED` marks commands not run live. Read with
[the skill](../SKILL.md).

```sh
NAME=build-1                                        # [a-z0-9-]{1,40}, no leading/trailing '-'
RG="$NAME"                                          # dedicated resource group per machine
LOC=norwayeast                                      # from step 2
SIZE=Standard_B1ls                                  # from step 2
SUB=<subscription id>
KEY_PATH="$HOME/.ssh/horizon-machine-$NAME"
KNOWN_HOSTS="$HOME/.ssh/horizon-machine-$NAME.known_hosts"
```

Always pass `--subscription "$SUB"` on every resource command and `-o json` on
reads. Never run `az account set` and never read or print credentials.

## 1. Preconditions (read-only)

```sh
az account show -o json --query "{name:name,id:id,state:state}"
```

Ready when exit is 0, `"state": "Enabled"`, and `id` is non-empty (set `SUB` to
that `id`; `az account list` lists others). Tell the person to install `az` or
run `az login` if not signed in.

## 2. Choose the region and type (read-only)

```sh
az account list-locations -o json --query "[?metadata.regionType=='Physical'].{name:name,displayName:displayName}"
az vm list-skus -l "$LOC" --resource-type virtualMachines --subscription "$SUB" -o json \
  --query "[?starts_with(name,'Standard_B')].{name:name,vCPUs:capabilities[?name=='vCPUs']|[0].value,memGB:capabilities[?name=='MemoryGB']|[0].value,restriction:restrictions[0].reasonCode}"
az vm image show -l "$LOC" --urn Canonical:ubuntu-24_04-lts:server:latest --subscription "$SUB" -o json \
  --query "{arch:architecture,os:osDiskImage.operatingSystem,version:version}"
```

- Pick a size whose `restriction` is `null`.
- **There is no `Ubuntu2404` alias:** always use
  `Canonical:ubuntu-24_04-lts:server:latest` (Gen2).
- Before a large size, check CPU quota with
  `az vm list-usage -l "$LOC" --subscription "$SUB" -o json --query "[?contains(localName,'CPUs')]"`.
- `az account list-locations` does not accept `--subscription`.

## 3. Rent

```sh
az group create -n "$RG" -l "$LOC" --subscription "$SUB" --tags horizon-managed=true "horizon-machine=$NAME" -o json
az network vnet create -g "$RG" -n "$RG-vnet" -l "$LOC" --address-prefixes 10.0.0.0/16 \
  --subnet-name "$RG-subnet" --subnet-prefixes 10.0.0.0/24 \
  --subscription "$SUB" --tags horizon-managed=true "horizon-machine=$NAME" -o json
az network nsg create -g "$RG" -n "$RG-nsg" -l "$LOC" --subscription "$SUB" \
  --tags horizon-managed=true "horizon-machine=$NAME" -o json
az network nsg rule create -g "$RG" --nsg-name "$RG-nsg" -n "$RG-ssh" --priority 100 \
  --protocol Tcp --direction Inbound --access Allow --source-address-prefixes '*' \
  --destination-port-ranges 22 --subscription "$SUB" -o json
az network public-ip create -g "$RG" -n "$RG-pip" -l "$LOC" --sku Standard --allocation-method Static \
  --subscription "$SUB" --tags horizon-managed=true "horizon-machine=$NAME" -o json
az network nic create -g "$RG" -n "$RG-nic" -l "$LOC" --vnet-name "$RG-vnet" --subnet "$RG-subnet" \
  --public-ip-address "$RG-pip" --network-security-group "$RG-nsg" \
  --subscription "$SUB" --tags horizon-managed=true "horizon-machine=$NAME" -o json
az vm create -g "$RG" -n "$RG-vm" -l "$LOC" --image Canonical:ubuntu-24_04-lts:server:latest --size "$SIZE" \
  --admin-username azureuser --ssh-key-values "@$KEY_PATH.pub" --nics "$RG-nic" --nsg-rule NONE \
  --os-disk-delete-option Delete --subscription "$SUB" \
  --tags horizon-managed=true "horizon-machine=$NAME" -o json
```

With `--nics`, pass no `--vnet-name`, `--subnet`, `--nsg`, or `--public-ip-address`.

## 4. Wait and read

`az vm create` blocks until running, though several fields return `null` with
`--nics`. Read live details with:

```sh
az vm show -g "$RG" -n "$RG-vm" -d --subscription "$SUB" -o json \
  --query "{name:name,location:location,vmSize:hardwareProfile.vmSize,powerState:powerState,publicIps:publicIps,privateIps:privateIps,admin:osProfile.adminUsername,diskSku:storageProfile.osDisk.managedDisk.storageAccountType}"
az resource list -g "$RG" --resource-type Microsoft.Compute/virtualMachines --subscription "$SUB" -o json \
  --query "[].{name:name,createdTime:createdTime}"
```

## 5. Wait for SSH and prepare `tmux`

The user is `azureuser` with passwordless `sudo`. Poll SSH every 10 seconds for
up to 3 minutes:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "azureuser@$IP" 'true'
```

Verify password auth is disabled and install `tmux` if absent:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "azureuser@$IP" \
    'sudo -n sshd -T | grep -i "^passwordauthentication "; command -v tmux || (sudo apt-get update && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y tmux)'
```

Connect interactively with `tmux new -A -s "$NAME"`.

## 6. Stop and start (UNVERIFIED)

```sh
az vm deallocate -g "$RG" -n "$RG-vm" --subscription "$SUB"
az vm start -g "$RG" -n "$RG-vm" --subscription "$SUB"
```

Always use `deallocate`, not `stop`: `az vm stop` continues billing compute.
Even while deallocated, the OS disk and static IP continue billing.

## 7. Delete and proof

The dedicated resource group is the cleanup boundary:

```sh
az vm delete -g "$RG" -n "$RG-vm" --yes --subscription "$SUB"    # ~11 s, removes OS disk   (ran)
az group delete -n "$RG" --yes --subscription "$SUB"             # ~138 s                   (ran)
```

Verify nothing remains (query disks subscription-wide since `$RG` no longer
exists after `az group delete`):

```sh
az group exists -n "$RG" --subscription "$SUB"                                                                      # false
az resource list --tag "horizon-machine=$NAME" --subscription "$SUB" -o json                                        # []
az disk list --subscription "$SUB" --query "[?tags.\"horizon-machine\"=='$NAME' || resourceGroup=='$RG']" -o json   # []
```

Then remove `"$KEY_PATH"`, `"$KEY_PATH.pub"`, and `"$KNOWN_HOSTS"`.

Find all managed resources in a later session:

```sh
az resource list --tag horizon-managed=true --subscription "$SUB" -o json \
  --query "[].{machine:tags.\"horizon-machine\",name:name,type:type,region:location,rg:resourceGroup,createdTime:createdTime}"
```

## 8. Traps

- `SkuNotAvailable`, `AllocationFailed`, and `ZonalAllocationFailed` name the
  failing size/region; report them and do not switch regions silently.
- Resource group names are unique per subscription.
- Newly created network objects can briefly answer `ResourceNotFound`; retry the
  same call rather than creating a second object.
- `az group delete` removes everything inside `$RG`; never reuse a pre-existing
  resource group for a rented machine.
- Never omit the two tags, or discovery misses the resources.
