# AWS with `aws`

Default-VPC EC2 workflow. Note: the read-only preflight commands marked `(ran)`
were verified live; create and delete commands are marked `UNVERIFIED` until
exercised against an account with write permissions. Always run the `--dry-run`
preflight in step 1 before attempting to rent. Read with [the skill](../SKILL.md).

```sh
NAME=build-1                                        # [a-z0-9-]{1,40}
REGION=<region>
TYPE=t3.micro                                       # from step 2 (probe t3.nano first if small)
PROFILE=<aws profile>                               # explicit per command; never edit ~/.aws
HZ="[{Key=horizon-managed,Value=true},{Key=horizon-machine,Value=$NAME}]"
AWS="aws --region $REGION --profile $PROFILE"
KEY_PATH="$HOME/.ssh/horizon-machine-$NAME"
KNOWN_HOSTS="$HOME/.ssh/horizon-machine-$NAME.known_hosts"
```

## 1. Preconditions and permission preflight (read-only)

```sh
$AWS sts get-caller-identity --output json --query '{account:Account,arn:Arn}'          # (ran)
$AWS ec2 describe-instance-types --filters Name=instance-type,Values=t3.nano,t3.micro --output json \
  --query 'InstanceTypes[].{type:InstanceType,vcpu:VCpuInfo.DefaultVCpus,memMiB:MemoryInfo.SizeInMiB}'
AMI=$($AWS ec2 describe-images --owners 099720109477 \
  --filters 'Name=name,Values=ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-amd64-server-*' \
            'Name=state,Values=available' --output text \
  --query 'Images|sort_by(@,&CreationDate)[-1].ImageId')
```

A 12-digit `account` and `arn` only prove authentication, not EC2 write
permission. Probe every mutating action with `--dry-run` (`DryRunOperation` =
allowed, `UnauthorizedOperation` = denied), using a throwaway temporary keypair
so step 1 leaves nothing under `~/.ssh`:

```sh
(PROBE_DIR=$(mktemp -d); trap 'rm -rf "$PROBE_DIR"' EXIT; \
  ssh-keygen -q -t ed25519 -N "" -f "$PROBE_DIR/probe" && \
  $AWS ec2 import-key-pair --key-name "$NAME-key" --public-key-material "fileb://$PROBE_DIR/probe.pub" --dry-run)
$AWS ec2 create-security-group --group-name "$NAME-sg" --description probe --dry-run
$AWS ec2 run-instances --image-id "$AMI" --instance-type "$TYPE" --count 1 --dry-run
```

`UnauthorizedOperation` is a hard stop before renting: never launch an instance
you cannot firewall or reach by SSH. Do not work around denied key or security
group permissions with EC2 Instance Connect, SSM, or user-data scripts. On
`Unable to locate credentials`, tell the person to run `aws configure sso`;
never ask for an access key.

## 2. Choose the region and type (read-only)

```sh
$AWS ec2 describe-regions --all-regions --output text --query 'Regions[].RegionName'
```

Include `,gpu:GpuInfo` in `describe-instance-types` when a GPU is requested. The
CLI prints no price; report only specs returned by the CLI.

## 3. Rent (UNVERIFIED)

Use `describe-images` (SSM parameter paths are frequently denied). A new
security group denies all inbound traffic until `tcp/22` is authorized:

```sh
VPC=$($AWS ec2 describe-vpcs --filters Name=isDefault,Values=true --output text --query 'Vpcs[0].VpcId')
SUBNET=$($AWS ec2 describe-subnets --filters "Name=vpc-id,Values=$VPC" Name=default-for-az,Values=true \
  --output text --query 'Subnets[0].SubnetId')
$AWS ec2 import-key-pair --key-name "$NAME-key" --public-key-material "fileb://$KEY_PATH.pub" \
  --tag-specifications "ResourceType=key-pair,Tags=$HZ" --output text --query 'KeyName'
SG=$($AWS ec2 create-security-group --group-name "$NAME-sg" --description "horizon-machine $NAME" \
  --vpc-id "$VPC" --tag-specifications "ResourceType=security-group,Tags=$HZ" \
  --output text --query 'GroupId')
$AWS ec2 authorize-security-group-ingress --group-id "$SG" --protocol tcp --port 22 --cidr 0.0.0.0/0
IID=$($AWS ec2 run-instances --image-id "$AMI" --instance-type "$TYPE" --count 1 \
  --key-name "$NAME-key" --security-group-ids "$SG" --subnet-id "$SUBNET" --associate-public-ip-address \
  --tag-specifications "ResourceType=instance,Tags=$HZ" "ResourceType=volume,Tags=$HZ" \
  --output text --query 'Instances[0].InstanceId')
```

## 4. Wait and read

```sh
$AWS ec2 wait instance-running --instance-ids "$IID"
$AWS ec2 describe-instances --instance-ids "$IID" --output json \
  --query 'Reservations[0].Instances[0].{state:State.Name,type:InstanceType,az:Placement.AvailabilityZone,ip:PublicIpAddress,launchTime:LaunchTime,rootDeleted:BlockDeviceMappings[0].Ebs.DeleteOnTermination}'
```

`ip` can be `null` for a few seconds after `running`; repeat `describe-instances`
until it is populated, and verify `rootDeleted` is `true`.

## 5. Wait for SSH and prepare `tmux`

Canonical Ubuntu AMIs use user `ubuntu` with passwordless `sudo`. Poll SSH
every 10 seconds for up to 3 minutes:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "ubuntu@$IP" 'true'
```

Canonical AMIs may omit `tmux`; check and install if needed:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "ubuntu@$IP" \
    'sudo -n sshd -T | grep -i "^passwordauthentication "; command -v tmux || (sudo apt-get update && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y tmux)'
```

Connect interactively with `tmux new -A -s "$NAME"`.

## 6. Stop and start (UNVERIFIED)

```sh
$AWS ec2 stop-instances --instance-ids "$IID"
$AWS ec2 start-instances --instance-ids "$IID"
$AWS ec2 wait instance-running --instance-ids "$IID"
```

Stopping ends compute charges, but the root EBS volume continues billing and the
ephemeral public IP changes on restart.

## 7. Delete and proof (this order, UNVERIFIED)

```sh
$AWS ec2 terminate-instances --instance-ids "$IID"
$AWS ec2 wait instance-terminated --instance-ids "$IID"
$AWS ec2 delete-security-group --group-id "$SG"      # DependencyViolation until ENI clears
$AWS ec2 delete-key-pair --key-name "$NAME-key"
```

Verify nothing active remains (`terminated` instances remain visible briefly, so
check `state`):

```sh
$AWS ec2 describe-instances --filters "Name=tag:horizon-machine,Values=$NAME" \
  --output json --query 'Reservations[].Instances[].{id:InstanceId,state:State.Name}'
$AWS ec2 describe-security-groups --filters "Name=group-name,Values=$NAME-sg" \
  --output json --query 'SecurityGroups[].GroupId'
$AWS ec2 describe-key-pairs --filters "Name=key-name,Values=$NAME-key" \
  --output text --query 'KeyPairs[].KeyName'
```

Then remove `"$KEY_PATH"`, `"$KEY_PATH.pub"`, and `"$KNOWN_HOSTS"`.

Find all managed instances in a later session (tags are per region):

```sh
$AWS ec2 describe-instances --filters "Name=tag:horizon-managed,Values=true" \
  --output json --query 'Reservations[].Instances[].{id:InstanceId,machine:Tags[?Key==`horizon-machine`].Value|[0],state:State.Name,ip:PublicIpAddress}'
```

## 8. Traps

- A read-only profile passes `sts get-caller-identity` and fails every create;
  always run `--dry-run` first.
- `VcpuLimitExceeded` and `InsufficientInstanceCapacity` are hard errors; report
  them and do not retry in a loop.
- New key pairs and security groups can take a moment to propagate.
- If `wait` exits 255, inspect `State.Name` directly before retrying.
- Any extra EBS volume or snapshot added manually needs its own delete.
- Never omit the two tags, or discovery misses the resource.
